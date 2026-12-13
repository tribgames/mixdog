//! The process side of MCP management: resolving the effective server set, connecting it on the
//! [`McpHub`], the status rows, the sign-in flows over the hub's sign-ins, and the
//! [`ExtensionHost`] operations. [`McpGlue`] is the [`McpRuntime`] of the
//! [`McpService`](crate::mcp_service::McpService), [`GlueHost`] its [`ExtensionHost`] and
//! [`GlueSecretOps`] its [`SecretOps`].
//!
//! Every session shares the one hub. The management operations below act on the hub's default
//! scope; a session's own scope is a key into the same hub that [`McpScopes`] opens and releases.
//!
//! A catalog connector is one hub server; its private account connections share one tool
//! catalog and route calls through the `account` selector.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::login::LoginFailure;
use mixdog_core_api::domain::login::LoginFlow;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::config::Env;
use crate::config::McpServerConfig;
use crate::config::TransportKind;
use crate::config::expand_env;
use crate::config::normalize_url;
use crate::config::transport_kind;
use crate::connector_accounts::AccountHealth;
use crate::connector_accounts::Health;
use crate::connector_accounts::in_use_account;
use crate::connector_model::AccountTarget;
use crate::connector_model::account_enabled;
use crate::connector_model::account_server;
use crate::connector_model::account_servers;
use crate::connector_model::account_target;
use crate::connector_model::accounts_of;
use crate::connector_model::connector_of_server;
use crate::connector_model::gmail_app_password_account;
use crate::connectors::google_client;
use crate::declaration_cache::DeclarationCache;
use crate::extension_service::ExtensionConfig;
use crate::extension_service::ExtensionHost;
use crate::hub::McpHub;
use crate::hub::ScopeReleased;
use crate::mcp_logins::LoginBackend;
use crate::mcp_logins::McpLogins;
use crate::mcp_logins::Started;
use crate::mcp_secrets::GmailVerifier;
use crate::mcp_secrets::KeychainOps;
use crate::mcp_secrets::SecretOps;
use crate::mcp_secrets::oauth_credential_of;
use crate::mcp_service::McpRuntime;
use crate::mcp_service::OAuthState;
use crate::mcp_service::has_configured_auth;
use crate::oauth::AccountMode;
use crate::oauth::McpOAuth;
use crate::oauth::OAuthEnv;
use crate::oauth::protocol::Protocol;
use crate::oauth::protocol::parse_challenge;
use crate::plugin_admin::PluginAdmin;
use crate::plugin_admin::clean;
use crate::plugin_admin::truthy;
use crate::plugin_servers::Catalog;
use crate::plugin_servers::declarations_of;
use crate::plugin_servers::resolve_mcp_server_catalog;
use crate::scope_runtime::Op;
use crate::scope_runtime::Resolved;
use crate::scope_runtime::ScopeConfigs;
use crate::scope_runtime::ScopeRuntime;
use crate::scope_runtime::request_scope;
use crate::server::McpServer;
use crate::server::Ready;
use crate::server::ServerState;
use crate::skill_catalog::SkillCatalog;
use crate::skills_service::SkillsService;

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const INITIALIZE_PROBE: &str = r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"mixdog-auth-probe","version":"1"}}}"#;

/// What the session layer knows about a thread when MCP needs to open or rotate its scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadScopeState {
    /// No such thread exists.
    Missing,
    /// The thread is closed and holds no MCP scope.
    Closed,
    /// The thread is active, with its current `mcpScopeId` if any.
    Active(Option<String>),
}

/// What the session layer answers the MCP side (Node's `getCurrentCwd`, `invalidatePreSessionToolSurface`,
/// `getTools`, `openInBrowser`, `announceStoredStateChange('plugins')`, `flushSkillsSave`).
#[async_trait]
pub trait McpSurface: Send + Sync {
    /// The folder the caller's session works in.
    async fn current_cwd(&self, thread: Option<&str>) -> Result<PathBuf, String>;
    /// The MCP scope the thread's session holds: the `mcpScopeId` of its stored header, which a spawned
    /// child takes from the session that spawned it (`spawn-plan.mjs:108`) and a session takes from its
    /// own seed. `Ok(None)`: no such thread, or it holds none; an `Err` read never ran.
    async fn thread_scope(&self, thread: &str) -> Result<Option<String>, String>;
    /// State of `thread`'s MCP scope when a reconnect must open or rotate it.
    async fn thread_scope_state(&self, thread: &str) -> Result<ThreadScopeState, String> {
        Ok(ThreadScopeState::Active(self.thread_scope(thread).await?))
    }
    /// Persists a newly minted `scope` onto `thread`'s header when its `mcpScopeId` still matches
    /// `expected`. Returns the `mcpScopeId` the thread holds afterwards, or `Err` with why it could
    /// not be assigned.
    async fn adopt_thread_scope(&self, _thread: &str, _expected: Option<&str>, _scope: &str) -> Result<Option<String>, String> {
        Err("cannot assign a new MCP scope to this thread".to_owned())
    }
    /// Rebuilds what new sessions see of the tool surface.
    async fn refresh_surface(&self);
    /// The names of the tools the session offers; a surface that cannot be read is the error.
    async fn tool_names(&self) -> Result<Vec<String>, String>;
    /// Opens the authorization URL in the host browser.
    fn open_browser(&self, url: &str);
    /// Tells the other processes the plugin registry changed.
    fn announce_plugins(&self);
    /// Writes the debounced skill-state save now.
    async fn flush_skills_save(&self);
}

/// Everything the glue is built from.
pub struct GlueInputs {
    pub hub: Arc<McpHub>,
    pub config: Arc<dyn ExtensionConfig>,
    pub admin: Arc<PluginAdmin>,
    pub declarations: Arc<DeclarationCache>,
    pub maintenance: MaintenanceIo,
    /// Where sign-ins are stored; the hub signs its servers in with it.
    pub oauth_env: OAuthEnv,
    pub env: Env,
    pub surface: Arc<dyn McpSurface>,
    pub health: Arc<AccountHealth>,
    /// Where the sign-in flows publish their `login:<flowId>` feeds.
    pub login_feeds: Arc<mixdog_core_api::feed_publisher::LoginFeeds>,
}

/// The name Node gives a connect failure that names no server (connect.mjs:124).
pub const GENERIC_FAILURE: &str = "mcp";

/// A server that did not connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub msg: String,
    pub auth_required: bool,
}

type HubView = (HashMap<String, LiveServer>, HashMap<String, Failure>, HashSet<String>, HashSet<String>);

/// A registered server's connection, as the status rows list it.
#[derive(Clone, Debug)]
pub struct LiveServer {
    pub tools: Vec<(String, String)>,
    pub capabilities: Value,
    /// What its configuration could not resolve (`missingEnvWarnings`), kept on the connection (`getMcpServerStatus`'s
    /// `warnings`, mcp/client.mjs:319).
    pub warnings: Vec<String>,
    /// Whether the connection is alive; false: it ended by itself, and the server stays registered with what it listed
    /// (`getMcpServerStatus`'s `connected`, mcp/client.mjs:307-320), which `statusRows` reads failed.
    pub connected: bool,
}

/// The owner of the runtime's own scope: the daemon, which closes it by exiting.
pub struct McpGlue {
    hub: Arc<McpHub>,
    config: Arc<dyn ExtensionConfig>,
    admin: Arc<PluginAdmin>,
    declarations: Arc<DeclarationCache>,
    maintenance: MaintenanceIo,
    oauth_env: OAuthEnv,
    env: Env,
    surface: Arc<dyn McpSurface>,
    health: Arc<AccountHealth>,
    logins: McpLogins,
    oauths: Mutex<HashMap<String, Arc<McpOAuth>>>,
    /// The plugin servers of the last catalog (`SecretOps::configured_servers` is synchronous).
    plugin_servers: Mutex<Map<String, Value>>,
    /// One chain per server for its toggles (`mcpToggleChains`, `resource-extension-sync.mjs:56`).
    toggle_chains: Mutex<HashMap<String, ToggleChain>>,
    /// The scopes' connection lifecycle (serialization, generations, readiness, ownership).
    scopes: Arc<ScopeRuntime>,
    /// Signalled each time a sign-in begins waiting for an account's own server.
    account_waits: tokio::sync::Notify,
}

/// The MCP scope of a session as the session layer opens and releases it: the scope id is created
/// at boot, the effective servers are connected under it, and they are disconnected when the
/// runtime closes.
#[async_trait]
pub trait McpScopes: Send + Sync {
    /// Opens `scope`, which `owner` holds, for the servers configured for `cwd`, and returns once
    /// the scope's first connect settled (a second opener waits for the first's). `Err`: the scope
    /// or the owner was released, so nothing is opened.
    async fn open(&self, scope: &str, owner: &str, cwd: &Path) -> Result<(), ScopeReleased>;
    /// [`open`](Self::open) without the wait: the scope is registered and its first connect started, and the
    /// caller goes on while it runs.
    fn start(&self, scope: &str, owner: &str, cwd: &Path) -> Result<(), ScopeReleased>;
    /// Whether `scope`'s first connect settled, so that its connected tools say what the scope has. A scope
    /// that is not open has no connect to wait for.
    fn first_connect_settled(&self, _scope: &str) -> bool {
        true
    }
    /// Releases every scope `owner` holds, exactly once: its servers close. Not awaited.
    fn release(&self, owner: &str);
    /// [`release`](Self::release) for an owner that only left memory: it may open a scope again when it comes back.
    fn release_unloaded(&self, owner: &str) {
        self.release(owner);
    }
    /// Releases one scope by id without closing its owner (when a freshly minted scope is discarded).
    fn release_scope(&self, _scope: &str) {}
    /// Starts the runtime scope if nothing has, for `cwd`, and returns its id at once without
    /// waiting for its first connect to settle. The control thread and pre-session preview read it;
    /// it is never owned or released by a session.
    fn start_runtime(&self, cwd: &Path) -> Result<String, ScopeReleased>;
    /// `awaitInitialMcpConnect()` for `scope`: returns once its first connect settled or the startup budget passed.
    async fn await_initial(&self, _scope: &str) {}
    /// A spawned agent's first turn follows current connection work, including a replacement,
    /// within the startup budget and a single agent grace `cap`.
    async fn await_initial_within(&self, _scope: &str, _cap: Duration) {}
    /// `onCwdChanged` (`boot/infrastructure.mjs:299`): the session that holds `scope` moved to `cwd`. Plugin
    /// servers without a declared cwd follow the session's folder, so the scope reconciles for it in place
    /// (`connectConfiguredMcp({ reconcile: true })`). A host with no scopes reconnects nothing.
    async fn cwd_changed(&self, _scope: &str, _cwd: &Path) {}
}

/// A server's toggle chain: the state last asked (`desired`) and the run in flight (`running`), which every
/// toggle asked while it runs returns.
struct ToggleChain {
    desired: bool,
    running: Option<futures::future::Shared<futures::future::BoxFuture<'static, Value>>>,
}

/// The chain's run: connects the state last asked until a connect ends with it still asked, then refreshes the
/// surface once; the chain is free again when it ends.
async fn run_toggle_chain(glue: Arc<McpGlue>, name: String) -> Value {
    let desired = |glue: &McpGlue| lock(&glue.toggle_chains).get(&name).map(|chain| chain.desired);
    let status = loop {
        let want = desired(&glue).expect("the chain is registered while it runs");
        let status = glue.connect_configured(Op::Only(name.clone(), want)).await;
        if desired(&glue) == Some(want) {
            break status;
        }
    };
    glue.surface.refresh_surface().await;
    if let Some(chain) = lock(&glue.toggle_chains).get_mut(&name) {
        chain.running = None;
    }
    status
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `envFlag('MIXDOG_DISABLE_MCP')`.
fn mcp_disabled() -> bool {
    let value = std::env::var("MIXDOG_DISABLE_MCP").unwrap_or_default().to_ascii_lowercase();
    matches!(value.as_str(), "1" | "true" | "yes" | "on")
}

fn empty_catalog() -> Catalog {
    Catalog { servers: Map::new(), sources: Map::new(), entries: Map::new(), plugins: Map::new(), warnings: Vec::new(), adoption: None }
}

struct Bridge(std::sync::Weak<McpGlue>);

impl McpGlue {
    pub fn new(inputs: GlueInputs) -> Arc<Self> {
        inputs.hub.set_oauth_env(inputs.oauth_env.clone());
        inputs.hub.set_account_runtime(crate::connector_transport::AccountRuntime {
            health: inputs.health.clone(),
            data_dir: inputs.admin.data_dir().to_path_buf(),
            maintenance: inputs.maintenance,
        });
        Arc::new_cyclic(|me| Self {
            logins: McpLogins::new(Arc::new(Bridge(me.clone())), inputs.login_feeds),
            scopes: ScopeRuntime::new(inputs.hub.clone(), Arc::new(GlueConfigs { glue: me.clone() })),
            hub: inputs.hub,
            config: inputs.config,
            admin: inputs.admin,
            declarations: inputs.declarations,
            maintenance: inputs.maintenance,
            oauth_env: inputs.oauth_env,
            env: inputs.env,
            surface: inputs.surface,
            health: inputs.health,
            oauths: Mutex::default(),
            plugin_servers: Mutex::default(),
            toggle_chains: Mutex::default(),
            account_waits: tokio::sync::Notify::new(),
        })
    }

    pub fn hub(&self) -> &Arc<McpHub> {
        &self.hub
    }

    /// The signal that a sign-in began waiting for an account's own server, for a test that answers the server only then.
    #[cfg(feature = "test-support")]
    pub fn account_waits(&self) -> &tokio::sync::Notify {
        &self.account_waits
    }

    /// The scopes' connection lifecycle, for a test's watch of its operations.
    #[cfg(feature = "test-support")]
    pub fn scope_runtime(&self) -> &Arc<ScopeRuntime> {
        &self.scopes
    }

    /// Connects the runtime scope, the one scope the daemon's own callers read, and returns once its
    /// first connect settled.
    pub async fn connect_runtime_scope(&self) -> Result<(), String> {
        let cwd = self.surface.current_cwd(None).await?;
        self.scopes.open_runtime(&cwd.to_string_lossy()).await.map(drop).map_err(|error| error.to_string())
    }

    /// Returns once the first connect of every open scope settled: the signal a recording or replay waits on before it
    /// submits a turn, so the first request does not depend on which server finished connecting first.
    pub async fn connections_settled(&self) {
        self.scopes.all_settled().await;
    }

    /// How many callers wait for a scope's first connect now (`load_tool` waiting for a server still connecting is one);
    /// the receiver follows the count: the signal a replay waits on before it lets a held connect go.
    pub fn first_connect_waiters(&self) -> tokio::sync::watch::Receiver<usize> {
        self.scopes.waiting_all()
    }

    /// Starts [`connect_runtime_scope`](Self::connect_runtime_scope) in the background and does not wait
    /// for it, as Node starts `void boot.connectConfiguredMcp()` while it boots (`boot/tools.mjs:57`); a
    /// failure is logged, as Node's `mcp:failed` profile line. The daemon calls this once at boot.
    pub fn start_runtime_scope(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let glue = Arc::clone(self);
        mixdog_rt::spawn("mcp-runtime-scope", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = glue.connect_runtime_scope().await {
                tracing::warn!(%error, "[mcp] the runtime scope did not connect");
            }
        })
    }

    /// The scope the request being served addresses (`McpRuntime::scope_of_request`, resolved when the
    /// request began), as Node's management calls read the calling runtime's own `getMcpScopeId()`
    /// (`mcp-glue/server-catalog.mjs:150`). `None`: nothing is connected for it, so nothing live is read.
    fn request_scope(&self) -> Option<String> {
        request_scope()
    }

    fn live_server(&self, name: &str) -> Option<Arc<McpServer>> {
        let scope = self.request_scope()?;
        self.hub.server_in(&scope, name).or_else(|| self.hub.servers_in(&scope).iter().find_map(|server| server.account_server(name)))
    }

    fn live_servers(&self) -> Vec<Arc<McpServer>> {
        self.request_scope().map(|scope| self.hub.servers_in(&scope)).unwrap_or_default()
    }

    fn live_oauth(&self, name: &str) -> Option<Arc<McpOAuth>> {
        self.hub.oauth_in(&self.request_scope()?, name)
    }
    /// `collectSkills`'s roots: the global `skills` folder, the skill folders of each enabled
    /// registered plugin, and the package's own bundle (`defaults/`, a plugin root outside the
    /// registry), in that precedence. An unreadable registry contributes no plugin root, as in Node.
    pub fn skill_roots(admin: Arc<PluginAdmin>, builtin_plugin_root: PathBuf) -> crate::skill_catalog::SkillRoots {
        use crate::skills::SkillRoot;
        use crate::skills::SkillSource;
        Arc::new(move |lane| {
            let mut roots = vec![SkillRoot { dir: admin.data_dir().join("skills"), source: SkillSource::Global, plugin: None }];
            for (id, root) in McpGlue::enabled_plugin_roots(&admin, lane) {
                if !McpGlue::path_present(lane, &root) {
                    continue;
                }
                roots.extend(McpGlue::existing_skills_roots(lane, &root).into_iter().map(|dir| SkillRoot {
                    dir,
                    source: SkillSource::Plugin,
                    plugin: id.clone(),
                }));
            }
            roots.extend(McpGlue::existing_skills_roots(lane, &builtin_plugin_root).into_iter().map(|dir| SkillRoot {
                dir,
                source: SkillSource::Builtin,
                plugin: None,
            }));
            roots
        })
    }

    fn path_present(lane: &mixdog_rt::InLane<MaintenanceIo>, path: &std::path::Path) -> bool {
        mixdog_statefile::metadata(lane, path).is_ok()
    }

    fn existing_skills_roots(lane: &mixdog_rt::InLane<MaintenanceIo>, root: &std::path::Path) -> Vec<PathBuf> {
        crate::plugins::skills_roots(lane, root).into_iter().filter(|dir| McpGlue::path_present(lane, dir)).collect()
    }

    /// The enabled registered plugins, including roots that might be created later.
    fn enabled_plugin_roots(admin: &PluginAdmin, lane: &mixdog_rt::InLane<MaintenanceIo>) -> Vec<(Option<String>, PathBuf)> {
        let mut out = Vec::new();
        for plugin in admin.list_registered_plugins(lane).unwrap_or_default() {
            if plugin.get("enabled") == Some(&Value::Bool(false)) {
                continue;
            }
            let root = PathBuf::from(clean(&plugin["root"]));
            if root.as_os_str().is_empty() {
                continue;
            }
            let id = [clean(&plugin["id"]), clean(&plugin["name"])].into_iter().find(|s| !s.is_empty());
            out.push((id, root));
        }
        out
    }

    /// What the skill list depends on, as watch targets: every skills root watched deep, or, while it does not exist yet, the
    /// step toward it in its nearest existing ancestor; each plugin root (its manifests) and the registry's folder
    /// shallow, so a plugin installed, removed or edited is seen.
    pub fn skill_watch_targets(admin: Arc<PluginAdmin>, builtin_plugin_root: PathBuf) -> crate::skill_catalog::SkillWatchTargets {
        use crate::skills_watch::WatchTargets;
        fn push(list: &mut Vec<PathBuf>, path: PathBuf) {
            if !list.contains(&path) {
                list.push(path);
            }
        }
        fn add(lane: &mixdog_rt::InLane<MaintenanceIo>, targets: &mut WatchTargets, dir: PathBuf, deep: bool) {
            let mut at = dir.as_path();
            while !McpGlue::path_present(lane, at) {
                let Some(parent) = at.parent() else { return };
                at = parent;
            }
            if at != dir {
                // Its creation is seen as the entry of the ancestor on the way to it; the collection it causes registers the rest.
                if let Some(step) = dir.strip_prefix(at).ok().and_then(|rest| rest.components().next()) {
                    push(&mut targets.entries, at.join(step));
                }
            } else {
                // Its parent reports its removal or rename, which a watch of the folder itself may miss or not outlive.
                push(&mut targets.entries, dir.clone());
                push(if deep { &mut targets.deep } else { &mut targets.shallow }, dir);
            }
        }
        Arc::new(move |lane| {
            let mut targets = WatchTargets::default();
            add(lane, &mut targets, admin.data_dir().join("skills"), true);
            add(lane, &mut targets, crate::skill_deps::dependencies_root(admin.data_dir()), true);
            add(lane, &mut targets, admin.data_dir().join("plugins"), false);
            for (_, root) in McpGlue::enabled_plugin_roots(&admin, lane) {
                // Node watches every manifest path; a file is seen through its folder (the nearest existing one while it is missing).
                add(lane, &mut targets, root.clone(), false);
                for file in crate::plugins::MANIFEST_FILES {
                    if let Some(folder) = root.join(file).parent() {
                        add(lane, &mut targets, folder.to_path_buf(), false);
                    }
                }
                for dir in crate::plugins::skills_roots(lane, &root) {
                    add(lane, &mut targets, dir, true);
                }
            }
            for dir in crate::plugins::skills_roots(lane, &builtin_plugin_root) {
                add(lane, &mut targets, dir, true);
            }
            targets
        })
    }

    // ── The effective server set ──────────────────────────────────────────────────────────

    /// `resolveCatalog()`: nothing while MCP is switched off.
    async fn resolve_catalog(&self) -> Catalog {
        if mcp_disabled() { empty_catalog() } else { self.resolve_configured_catalog().await }
    }

    /// `resolveConfiguredCatalog()`: user and plugin servers, disabled included.
    async fn resolve_configured_catalog(&self) -> Catalog {
        let cwd = self.surface.current_cwd(None).await.map(|cwd| cwd.to_string_lossy().into_owned());
        let catalog = self.catalog_at(cwd).await;
        *lock(&self.plugin_servers) =
            catalog.servers.iter().filter(|(name, _)| catalog.sources.get(*name) == Some(&json!("plugin"))).map(|(k, v)| (k.clone(), v.clone())).collect();
        self.forget_unbound_sign_ins(&catalog);
        catalog
    }

    /// A fallback sign-in object ([`Self::oauth_of`]) goes once no configured server or account binds its credential.
    fn forget_unbound_sign_ins(&self, catalog: &Catalog) {
        let mut bound = std::collections::HashSet::new();
        for (name, cfg) in &catalog.servers {
            let Ok(config) = McpServerConfig::from_entry(name, cfg, &self.env) else { continue };
            bound.extend(config.oauth.iter().map(|binding| binding.credential_key.clone()));
            bound.extend(config.accounts.iter().filter_map(|account| account.server.oauth.as_ref()).map(|binding| binding.credential_key.clone()));
        }
        lock(&self.oauths).retain(|key, _| bound.contains(key));
    }

    /// The configured servers for a working folder (`resolveMcpServerCatalog` at `cwd`).
    async fn catalog_at(&self, cwd: Result<String, String>) -> Catalog {
        let config = Value::Object(self.config.agent());
        let (admin, declarations) = (Arc::clone(&self.admin), Arc::clone(&self.declarations));
        // A working folder that cannot be read is reported as the registry failing to load is: the
        // catalog is empty and says why.
        let ran = match cwd {
            Ok(cwd) => {
                let config = config.clone();
                let job = move |lane: &mixdog_rt::InLane<MaintenanceIo>| {
                    let data = admin.data_dir().to_string_lossy().into_owned();
                    match admin.list_registered_plugins(lane) {
                        Ok(rows) => {
                            let declared = declarations_of(&rows, &|root| declarations.load(lane, root));
                            (resolve_mcp_server_catalog(&config, &declared, &cwd, &data), None)
                        }
                        Err(error) => (resolve_mcp_server_catalog(&config, &[], &cwd, &data), Some(error.0)),
                    }
                };
                match self.maintenance.submit_wait(&CancellationToken::new(), job).await {
                    Ok(handle) => handle.await.map_err(|e| e.to_string()),
                    Err(error) => Err(error.to_string()),
                }
            }
            Err(message) => Err(format!("the working folder could not be read: {message}")),
        };
        let (mut catalog, registry_error) = match ran {
            Ok(done) => done,
            Err(message) => (empty_catalog(), Some(message)),
        };
        if let Some(message) = registry_error {
            catalog.warnings.insert(0, json!({"message": format!("plugin MCP servers unavailable: {message}")}));
        }
        catalog
    }

    /// The data folder (`_mixdogPlugin.data`) of every enabled plugin server of `catalog`, by its name. A server whose
    /// configuration cannot be turned into a connection is listed too: Node makes the folder of a connect that then
    /// fails.
    fn plugin_data_folders(catalog: &Catalog) -> Vec<(String, PathBuf)> {
        catalog
            .servers
            .iter()
            .filter(|(_, cfg)| cfg.get("enabled") != Some(&Value::Bool(false)))
            .filter_map(|(name, cfg)| {
                let data = cfg.pointer("/_mixdogPlugin/data").and_then(Value::as_str).filter(|data| !data.is_empty())?;
                Some((name.clone(), PathBuf::from(data)))
            })
            .collect()
    }

    /// `ensurePluginServerData` (`plugin-servers.mjs`) just before a connect (`connect.mjs`, `server-connection.mjs`):
    /// `folders` exist, as one maintenance-lane job. A folder that cannot be made is answered with why: its server fails
    /// to connect, as Node's throwing `mkdirSync` fails it.
    async fn make_plugin_data_folders(&self, folders: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
        if folders.is_empty() {
            return Vec::new();
        }
        let all = folders.clone();
        let job = move |lane: &mixdog_rt::InLane<MaintenanceIo>| {
            folders
                .iter()
                .filter_map(|folder| {
                    mixdog_statefile::create_dir_all(lane, folder)
                        .err()
                        .map(|error| (folder.clone(), format!("could not create the plugin data folder {}: {error}", folder.display())))
                })
                .collect::<Vec<_>>()
        };
        let ran = match self.maintenance.submit_wait(&CancellationToken::new(), job).await {
            Ok(handle) => handle.await.map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        match ran {
            Ok(failed) => failed,
            Err(error) => all.into_iter().map(|folder| (folder, format!("could not create the plugin data folder: {error}"))).collect(),
        }
    }

    /// The hub servers a configured server or an account name stands for.
    fn targets_of(catalog: &Catalog, name: &str) -> Vec<String> {
        if let Some(target) = account_target(&catalog.servers, name) {
            return vec![target.server_name];
        }
        vec![name.to_owned()]
    }

    /// The connections the catalog asks for, and the servers whose configuration could not be
    /// turned into one.
    fn configs_of(&self, catalog: &Catalog) -> (Vec<McpServerConfig>, HashMap<String, String>) {
        let mut out = Vec::new();
        let mut bad = HashMap::new();
        for (name, cfg) in &catalog.servers {
            match McpServerConfig::from_entry(name, cfg, &self.env) {
                Ok(config) => out.push(config),
                Err(error) => {
                    if cfg.get("enabled") != Some(&Value::Bool(false)) {
                        bad.insert(name.clone(), crate::config::scrub(&error.to_string(), &[]));
                    }
                }
            }
        }
        (out, bad)
    }

    /// Every open scope runs `op` behind its own earlier operations, each resolving its
    /// configuration in its own turn. With no scope open nothing connects: the change is
    /// configuration only, and the next scope opened reads it. The answer is the status now.
    async fn connect_configured(&self, op: Op) -> Value {
        for task in self.scopes.fan_out(&op) {
            let _ = task.await;
        }
        self.runtime_scoped(self.status_now()).await
    }

    /// Runs `work` for the scope a read with no request in flight uses: the runtime's own (Node's
    /// `getMcpScopeId()` of the runtime serving the call), never nothing. Inside a request the request's
    /// scope stands.
    async fn runtime_scoped<F: std::future::Future>(&self, work: F) -> F::Output {
        if crate::scope_runtime::in_request() {
            return work.await;
        }
        let scope = match self.scope_of_request(None).await {
            Ok(scope) => scope,
            Err(error) => {
                tracing::warn!(%error, "the runtime's MCP scope is not connected");
                None
            }
        };
        crate::scope_runtime::with_request_scope(scope, work).await
    }
    // ── Sign-in state ─────────────────────────────────────────────────────────────────────

    fn binding_of(&self, cfg: &Value) -> Option<crate::config::OAuthBinding> {
        let name = cfg.get("name").and_then(Value::as_str).unwrap_or("server");
        McpServerConfig::from_entry(name, cfg, &self.env).ok()?.oauth
    }

    /// The sign-in object of the configured server or account `name`.
    fn oauth_for(&self, catalog: &Catalog, name: &str) -> Option<Arc<McpOAuth>> {
        let mut cfg = match account_target(&catalog.servers, name) {
            Some(target) => target.account_cfg.clone(),
            None => catalog.servers.get(name)?.clone(),
        };
        cfg.as_object_mut()?.insert("name".to_owned(), json!(name));
        self.oauth_of(&cfg)
    }

    /// The sign-in object of `cfg`: the live server's own, else one shared by credential key. Either is the one of
    /// `cfg` only while it was made for the address `cfg` names: a token is sent to the address its object holds.
    fn oauth_of(&self, cfg: &Value) -> Option<Arc<McpOAuth>> {
        let binding = self.binding_of(cfg)?;
        let made_for = |oauth: &Arc<McpOAuth>| oauth.binding().credential_key == binding.credential_key && oauth.binding().url == binding.url;
        if let Some(name) = cfg.get("name").and_then(Value::as_str)
            && let Some(live) = self.live_oauth(name)
            && made_for(&live)
        {
            return Some(live);
        }
        let mut all = lock(&self.oauths);
        if let Some(found) = all.get(&binding.credential_key).filter(|found| made_for(found)) {
            return Some(Arc::clone(found));
        }
        let key = binding.credential_key.clone();
        let made = McpOAuth::new(binding, &self.oauth_env).ok()?;
        all.insert(key, Arc::clone(&made));
        Some(made)
    }

    /// `getMcpServerOAuthState(cfg)`.
    async fn oauth_value(&self, cfg: &Value) -> Option<Value> {
        oauth_credential_of(cfg, &self.env)?;
        if has_configured_auth(cfg) {
            return None;
        }
        let oauth = self.oauth_of(cfg)?;
        // A marker read that did not run is not "signed out": report the error, no sign-in state.
        let signed_in = match oauth.has_stored_tokens().await {
            Ok(signed_in) => signed_in,
            Err(_) => return Some(json!({"error": "sign-in state unavailable: the lane did not run the read"})),
        };
        if !signed_in {
            return Some(json!({"signedIn": false}));
        }
        let who = match oauth.stored_identity().await {
            Ok(who) => who,
            Err(_) => return Some(json!({"error": "sign-in state unavailable: the lane did not run the read"})),
        };
        Some(json!({
            "signedIn": true,
            "account": who.as_ref().map(|w| w.account.clone()).unwrap_or_default(),
            "workspace": who.as_ref().map(|w| w.workspace.clone()).unwrap_or_default(),
            "forcedAccountChoice": who.is_some_and(|w| w.forced_choice),
        }))
    }

    // ── Status ────────────────────────────────────────────────────────────────────────────

    /// What the hub says per server name: the connected ones, the failed ones, and the enabled ones
    /// whose connect is still running.
    fn hub_view(&self, catalog: &Catalog) -> HubView {
        let mut live = HashMap::new();
        let mut failures = HashMap::new();
        let mut connecting = HashSet::new();
        let mut account_names = HashSet::new();
        let scope = self.request_scope();
        let first_connecting = scope.as_deref().is_some_and(|scope| self.scopes.is_open(scope) && !self.scopes.first_connect_settled(scope));
        let is_starting = |server: &Arc<crate::server::McpServer>| -> bool {
            matches!(&*server.state(), ServerState::Starting)
                && (first_connecting || server.attempt_running() || server.scheduled_start().is_some_and(|done| !done.is_cancelled()))
        };
        let one = |server: &Arc<crate::server::McpServer>| -> (Option<LiveServer>, Option<Failure>) {
            let oauth_needed = self.live_oauth(server.name()).is_some_and(|o| o.sign_in_required());
            let listed = |connection: &Arc<Ready>, connected: bool| LiveServer {
                tools: connection.catalog.entries.iter().map(|e| (e.qualified.clone(), e.description.clone())).collect(),
                capabilities: connection.capabilities.clone(),
                warnings: server.config().warnings.clone(),
                connected,
            };
            match &*server.state() {
                ServerState::Ready(ready) => (Some(listed(ready, true)), None),
                // `getMcpServerStatus` (mcp/client.mjs:307-320): a connection that ended by itself stays registered, not
                // alive, with the tools, capabilities and warnings it had.
                ServerState::Failed { cause } => {
                    (server.connection().map(|dead| listed(&dead, false)), Some(Failure { msg: cause.clone(), auth_required: oauth_needed }))
                }
                _ => (None, None),
            }
        };
        for (name, cfg) in &catalog.servers {
            let enabled = cfg.get("enabled") != Some(&Value::Bool(false));
            let accounts = account_servers(cfg);
            if accounts.is_empty() {
                match self.live_server(name) {
                    Some(server) => {
                        let (l, f) = one(&server);
                        if enabled && l.is_none() && f.is_none() && is_starting(&server) {
                            connecting.insert(name.clone());
                        }
                        live.extend(l.map(|l| (name.clone(), l)));
                        failures.extend(f.map(|f| (name.clone(), f)));
                    }
                    None => {
                        if enabled && first_connecting {
                            connecting.insert(name.clone());
                        }
                    }
                }
                continue;
            }
            let parent = self.live_server(name);
            let (parent_live, parent_failure) = parent.as_ref().map(one).unwrap_or((None, None));
            let mut merged = parent_live;
            let mut failed = Vec::new();
            let mut any_starting = parent.as_ref().is_some_and(is_starting);
            for account in &accounts {
                let account_name = clean(&account["name"]);
                let acct_enabled = account.get("enabled") != Some(&Value::Bool(false));
                account_names.insert(account_name.clone());
                let Some(server) = parent.as_ref().and_then(|server| server.account_server(&account_name)) else {
                    if enabled && acct_enabled && first_connecting {
                        any_starting = true;
                    }
                    continue;
                };
                if enabled && acct_enabled && is_starting(&server) {
                    any_starting = true;
                }
                let (l, f) = one(&server);
                // A connector merges the accounts that are connected; a dead one is among its failures.
                if let Some(l) = l.filter(|l| l.connected) {
                    let slot =
                        merged.get_or_insert(LiveServer { tools: Vec::new(), capabilities: l.capabilities.clone(), warnings: Vec::new(), connected: true });
                    for warning in l.warnings {
                        if !slot.warnings.contains(&warning) {
                            slot.warnings.push(warning);
                        }
                    }
                }
                if let Some(f) = f {
                    failures.insert(account_name.clone(), f.clone());
                    failed.push(f);
                }
            }
            if let Some(m) = merged {
                live.insert(name.clone(), m);
            } else if let Some(first) = failed.first() {
                let all_auth = failed.iter().all(|f| f.auth_required);
                failures.insert(name.clone(), Failure { msg: first.msg.clone(), auth_required: all_auth });
            } else if let Some(own) = parent_failure {
                // No account failed on its own: the connector's own failed connect is the cause shown.
                failures.insert(name.clone(), own);
            } else if enabled && any_starting {
                connecting.insert(name.clone());
            }
        }
        for (name, msg) in self.configs_of(catalog).1.iter() {
            failures.entry(name.clone()).or_insert(Failure { msg: msg.clone(), auth_required: false });
        }
        // A scope whose first connect did not return carries one generic failure named `mcp`, matched by
        // server name: only a server literally named `mcp` shows `failed`.
        record_scope_failure(&mut failures, self.request_scope().and_then(|scope| self.scopes.failure_of(&scope)));
        // Servers the catalog does not name (and that are no connector account): listed as connected.
        for server in self.live_servers() {
            if catalog.servers.contains_key(server.name()) || account_names.contains(server.name()) {
                continue;
            }
            if let (Some(l), f) = one(&server) {
                // A dead one's row carries how its connection ended (`getMcpServerStatus`'s `error`).
                if let Some(f) = f {
                    failures.entry(server.name().to_owned()).or_insert(f);
                }
                live.insert(server.name().to_owned(), l);
            }
        }
        (live, failures, connecting, account_names)
    }

    async fn status_now(&self) -> Value {
        self.status_with_catalog().await.1
    }

    /// `pluginMcpSummary()` (`server-catalog.mjs`): per plugin id the declaration format and errors and
    /// the status rows of the servers it declares, from the catalog the rows were built over. Read in
    /// the scope the request addresses, as [`status_now`](Self::status_now) is.
    async fn plugin_mcp_summary(&self) -> Value {
        let (catalog, status) = self.status_with_catalog().await;
        let rows: HashMap<&str, &Value> = status["servers"].as_array().into_iter().flatten().filter_map(|row| Some((row["name"].as_str()?, row))).collect();
        let plugins = catalog.plugins.iter().map(|(id, plugin)| {
            let servers: Vec<Value> = plugin["servers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|name| name.as_str().and_then(|name| rows.get(name)).map_or(Value::Null, |row| (*row).clone()))
                .collect();
            (id.clone(), json!({"format": plugin["format"], "errors": plugin["errors"], "servers": servers}))
        });
        Value::Object(plugins.collect())
    }

    /// The MCP status with the catalog its rows were built over.
    async fn status_with_catalog(&self) -> (Catalog, Value) {
        let scope_open = self.request_scope().as_deref().is_some_and(|scope| self.scopes.is_open(scope));
        if mcp_disabled() {
            return (
                empty_catalog(),
                json!({
                    "servers": [], "configuredCount": 0, "connectedCount": 0, "failedCount": 0,
                    "googleClient": google_client().is_some(),
                    "scopeOpen": scope_open,
                }),
            );
        }
        let catalog = self.resolve_configured_catalog().await;
        let (live, failures, connecting, _) = self.hub_view(&catalog);
        let mut oauth: HashMap<String, Value> = HashMap::new();
        let mut in_use: HashMap<String, (String, String)> = HashMap::new();
        for (name, cfg) in &catalog.servers {
            let mut named = cfg.clone();
            if let Some(map) = named.as_object_mut() {
                map.insert("name".to_owned(), json!(name));
            }
            if let Some(state) = self.oauth_value(&named).await {
                oauth.insert(name.clone(), state);
            }
            for account in account_servers(cfg) {
                if let Some(state) = self.oauth_value(&account).await {
                    oauth.insert(clean(&account["name"]), state);
                }
            }
            if !accounts_of(cfg).is_empty()
                && let Some(connector) = connector_of_server(cfg)
            {
                let (dir, id) = (self.admin.data_dir().to_path_buf(), connector.id.to_owned());
                let job = move |lane: &mixdog_rt::InLane<MaintenanceIo>| in_use_account(lane, &dir, &id);
                let read = match self.maintenance.submit_wait(&CancellationToken::new(), job).await {
                    Ok(handle) => handle.await.ok().and_then(Result::ok).flatten(),
                    Err(_) => None,
                };
                if let Some(record) = read {
                    in_use.insert(connector.id.to_owned(), record);
                }
            }
        }
        let health: HashMap<String, Health> = catalog
            .servers
            .values()
            .flat_map(account_servers)
            .filter_map(|a| {
                let name = clean(&a["name"]);
                self.health.get(&name).map(|h| (name, h))
            })
            .collect();
        let pending: HashSet<String> = catalog.servers.keys().cloned().chain(live.keys().cloned()).filter(|n| self.logins.is_pending(n)).collect();
        let mut status = status_value(&StatusInput {
            catalog: &catalog,
            live: &live,
            failures: &failures,
            login_pending: &pending,
            connecting: &connecting,
            oauth: &oauth,
            health: &health,
            in_use: &in_use,
            google_client: google_client().is_some(),
        });
        if let Some(map) = status.as_object_mut() {
            let scope_open = self.request_scope().as_deref().is_some_and(|scope| self.scopes.is_open(scope));
            map.insert("scopeOpen".to_owned(), json!(scope_open));
        }
        (catalog, status)
    }

    fn account_error(&self, catalog: &Catalog, name: &str) -> String {
        let server = match account_target(&catalog.servers, name) {
            Some(target) => self.live_server(&target.server_name).and_then(|server| server.account_server(name)),
            None => self.live_server(name),
        };
        let Some(server) = server else { return String::new() };
        match &*server.state() {
            ServerState::Failed { cause } => {
                if self.live_oauth(name).is_some_and(|o| o.sign_in_required()) {
                    "Sign-in required".to_owned()
                } else {
                    cause.clone()
                }
            }
            _ => String::new(),
        }
    }

    /// `reconnectOne`: the server (or the accounts of the connector) connects again.
    async fn reconnect_one(&self, name: &str) -> (bool, Option<String>) {
        self.connect_configured(Op::Only(name.to_owned(), true)).await;
        let catalog = self.resolve_configured_catalog().await;
        let mut error = None;
        for target in Self::targets_of(&catalog, name) {
            let Some(server) = self.live_server(&target) else { continue };
            match &*server.state() {
                ServerState::Ready(_) => return (true, None),
                ServerState::Failed { cause } => error = error.or(Some(cause.clone())),
                _ => {}
            }
        }
        (false, error)
    }

    /// Waits until the connect a reconnect scheduled for account `name`'s own server ended, connected or failed. A
    /// connector answers its reconnect as soon as any account of it is ready, which may be before this one's server
    /// answered. The wait is as long as that connect: within its startup budget, and with the budget disabled until the
    /// server settles or the login that waits is cancelled. Not an account, or no such server: no wait.
    async fn account_connect_settled(&self, catalog: &Catalog, name: &str) {
        let Some(target) = account_target(&catalog.servers, name) else { return };
        let Some(server) = self.live_server(&target.server_name).and_then(|connector| connector.account_server(name)) else { return };
        let scheduled = server.scheduled_start();
        let Some(ended) = scheduled else { return };
        // Signalled by the wait itself, when it is first polled: an arm that did not await it signals nothing.
        let settled = async {
            self.account_waits.notify_one();
            ended.cancelled().await;
        };
        match server.config().startup_timeout {
            Some(budget) => drop(mixdog_rt::time::timeout(budget + Duration::from_secs(5), settled).await),
            None => settled.await,
        }
    }
}

#[async_trait]
impl McpScopes for McpGlue {
    async fn open(&self, scope: &str, owner: &str, cwd: &Path) -> Result<(), ScopeReleased> {
        self.scopes.open(scope, owner, &cwd.to_string_lossy()).await
    }

    fn start(&self, scope: &str, owner: &str, cwd: &Path) -> Result<(), ScopeReleased> {
        self.scopes.start(scope, owner, &cwd.to_string_lossy())
    }

    fn first_connect_settled(&self, scope: &str) -> bool {
        self.scopes.first_connect_settled(scope)
    }

    fn release(&self, owner: &str) {
        self.scopes.release(owner);
    }

    fn release_unloaded(&self, owner: &str) {
        self.scopes.release_unloaded(owner);
    }

    fn release_scope(&self, scope: &str) {
        self.scopes.release_scope(scope);
    }

    fn start_runtime(&self, cwd: &Path) -> Result<String, ScopeReleased> {
        self.scopes.start_runtime(&cwd.to_string_lossy())
    }

    async fn cwd_changed(&self, scope: &str, cwd: &Path) {
        self.scopes.cwd_changed(scope, &cwd.to_string_lossy()).await;
    }

    async fn await_initial(&self, scope: &str) {
        self.scopes.await_initial(scope).await;
    }

    async fn await_initial_within(&self, scope: &str, cap: Duration) {
        self.scopes.await_initial_within(scope, cap).await;
    }
}

/// The configuration a scope connects: the catalog at the folder the scope works in.
struct GlueConfigs {
    glue: std::sync::Weak<McpGlue>,
}

#[async_trait]
impl ScopeConfigs for GlueConfigs {
    async fn resolve(&self, _scope: &str, cwd: &str, only: Option<&str>) -> Resolved {
        let Some(glue) = self.glue.upgrade() else { return Resolved { configs: Vec::new(), targets: Vec::new(), data_folders: Vec::new() } };
        let catalog = if mcp_disabled() { empty_catalog() } else { glue.catalog_at(Ok(cwd.to_owned())).await };
        let (configs, _) = glue.configs_of(&catalog);
        let targets = only.map(|name| McpGlue::targets_of(&catalog, name)).unwrap_or_default();
        Resolved { configs, targets, data_folders: McpGlue::plugin_data_folders(&catalog) }
    }

    async fn make_data_folders(&self, folders: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
        match self.glue.upgrade() {
            Some(glue) => glue.make_plugin_data_folders(folders).await,
            None => Vec::new(),
        }
    }
}
/// Why server or account `name` of `servers` may not be signed in: it, or the connector server holding it, is switched off.
fn disabled_for_sign_in(servers: &Map<String, Value>, name: &str) -> Option<crate::mcp_error_codes::McpFailure> {
    use crate::mcp_error_codes::{McpErrorCode, McpFailure};
    let off = |cfg: &Value| cfg.get("enabled") == Some(&Value::Bool(false));
    match account_target(servers, name) {
        Some(target) if off(&target.cfg) => Some(McpFailure::coded(McpErrorCode::Disabled, format!("MCP server is disabled: {}", target.server_name))),
        Some(target) if !crate::connector_model::account_enabled(&target.account) => {
            Some(McpFailure::coded(McpErrorCode::Disabled, format!("MCP server is disabled: {name}")))
        }
        Some(_) => None,
        None => servers.get(name).filter(|cfg| off(cfg)).map(|_| McpFailure::coded(McpErrorCode::Disabled, format!("MCP server is disabled: {name}"))),
    }
}

/// The configuration server or account `name` of `servers` signs in with (named after it), and its account if it is
/// one; refused when it, or the connector server holding it, is switched off or gone.
fn sign_in_target(servers: &Map<String, Value>, name: &str) -> Result<(Option<AccountTarget>, Value), crate::mcp_error_codes::McpFailure> {
    use crate::mcp_error_codes::{McpErrorCode, McpFailure};
    if let Some(refusal) = disabled_for_sign_in(servers, name) {
        return Err(refusal);
    }
    let account = account_target(servers, name);
    let mut named = match &account {
        Some(target) => target.account_cfg.clone(),
        None => servers.get(name).cloned().ok_or_else(|| McpFailure::coded(McpErrorCode::NotConfigured, format!("MCP server not configured: {name}")))?,
    };
    if let Some(map) = named.as_object_mut() {
        map.insert("name".to_owned(), json!(name));
    }
    Ok((account, named))
}

#[async_trait]
impl LoginBackend for Bridge {
    async fn start(&self, name: &str, mode: AccountMode, beside: bool) -> Result<Started, crate::mcp_error_codes::McpFailure> {
        use crate::mcp_error_codes::{McpErrorCode, McpFailure};
        let glue = self.0.upgrade().ok_or_else(|| McpFailure::plain("the MCP runtime is gone"))?;
        // The catalog read here may be newer than the one the request was checked against.
        let catalog = glue.resolve_catalog().await;
        let (account, named) = sign_in_target(&catalog.servers, name)?;
        // The login is in progress for the whole of this start: either reconnect below dials the server whatever is
        // stored, a sign-in the status still lists after its secret went included.
        let _login = glue.oauth_of(&named).map(|oauth| oauth.login_in_progress());
        // 연결 / 다시 인증 of a signed-in server: its stored sign-in (refreshed as needed) is tried first.
        let signed_in = glue.oauth_value(&named).await.is_some_and(|s| s["signedIn"] == json!(true));
        // A signed-in switch reconnects nothing here.
        let reconnects = !(signed_in && mode == AccountMode::Switch);
        if signed_in && mode != AccountMode::Switch {
            let (connected, _) = glue.reconnect_one(name).await;
            if connected && (account.is_none() || glue.account_error(&catalog, name).is_empty()) {
                return Ok(Started::Connected);
            }
        }
        // The server need not be connected: its sign-in is the one its credential key names (Node reads it from the config too).
        let no_oauth = || McpFailure::coded(McpErrorCode::NoOAuth, format!("MCP server \"{name}\" does not use OAuth sign-in"));
        glue.oauth_of(&named).ok_or_else(no_oauth)?;
        // `authorizedFetch`: the login starts from the challenge the server answers its own transport's request with now (a
        // 403 asking for more scope included), so a server that is not signed in is asked once more, through that transport.
        if !signed_in {
            glue.reconnect_one(name).await;
        }
        // Only a connect this start caused is waited for.
        if reconnects {
            glue.account_connect_settled(&catalog, name).await;
        }
        // The account, or its connector server, may have been switched off or removed while it reconnected: what signs in
        // is what the configuration holds now, and nothing that was switched off is contacted.
        let (_, named) = sign_in_target(&glue.resolve_catalog().await.servers, name)?;
        // The connection just made holds the refusal of its own endpoint.
        let oauth = glue.oauth_of(&named).ok_or_else(no_oauth)?;
        let flow = if beside || mode == AccountMode::Switch { oauth.login_flow_beside(name, mode) } else { oauth.login_flow(name, mode) };
        let started = flow.with_challenge(oauth.refusal_challenge().as_deref()).start().await;
        match started {
            Ok(session) => Ok(Started::Browser(session)),
            Err(mixdog_core_api::domain::login::LoginError::Failed(LoginFailure::Failed { code, message })) => Err(McpFailure::of_login(&code, message)),
            Err(_) => Err(McpFailure::plain("MCP OAuth sign-in could not start")),
        }
    }

    async fn settle(&self, name: &str, mode: AccountMode, beside: bool, account: Option<String>) -> (bool, Option<crate::mcp_error_codes::McpFailure>) {
        use crate::mcp_error_codes::McpFailure;
        let Some(glue) = self.0.upgrade() else { return (false, Some(McpFailure::plain("the MCP runtime is gone"))) };
        let catalog = glue.resolve_catalog().await;
        let target = account_target(&catalog.servers, name);
        let transactional = beside || mode == AccountMode::Switch;
        let rollback = || async {
            if transactional && let Some(oauth) = glue.oauth_for(&catalog, name) {
                // No Node step to compare (the transactional switch is Rust's own); a sign-in that is not
                // put back stays the new account, so the failure is logged rather than lost.
                if let Err(error) = oauth.rollback_switch().await {
                    tracing::warn!(server = name, "the previous sign-in was not restored: {error:?}");
                }
            }
        };
        // The same account twice would leave `account` ambiguous.
        if let (Some(target), Some(address)) = (&target, account.as_deref().filter(|a| !a.is_empty())) {
            for other in account_servers(&target.cfg) {
                if clean(&other["name"]) == name {
                    continue;
                }
                let theirs = glue.oauth_value(&other).await.and_then(|s| s["account"].as_str().map(str::to_lowercase)).unwrap_or_default();
                if theirs == address.to_lowercase() {
                    rollback().await;
                    glue.reconnect_one(name).await;
                    return (false, Some(McpFailure::plain(format!("{address} is already connected"))));
                }
            }
        }
        let (connected, error) = glue.reconnect_one(name).await;
        let account_error = if target.is_some() { glue.account_error(&catalog, name) } else { String::new() };
        if connected && account_error.is_empty() {
            if transactional && let Some(oauth) = glue.oauth_for(&catalog, name) {
                oauth.keep_switch();
            }
            return (true, None);
        }
        if transactional {
            rollback().await;
            glue.reconnect_one(name).await;
            return (
                false,
                Some(McpFailure::plain(if !account_error.is_empty() {
                    account_error
                } else {
                    error.unwrap_or_else(|| "The new sign-in could not connect".to_owned())
                })),
            );
        }
        (false, error.map(McpFailure::plain))
    }

    fn open_browser(&self, url: &str) {
        if let Some(glue) = self.0.upgrade() {
            glue.surface.open_browser(url);
        }
    }

    async fn completed(&self, _name: &str) {
        if let Some(glue) = self.0.upgrade() {
            glue.surface.refresh_surface().await;
        }
    }
}

// ── The status rows ───────────────────────────────────────────────────────────────────────

pub struct StatusInput<'a> {
    pub catalog: &'a Catalog,
    /// Connected servers by name (a connector by its own name, merged over its accounts).
    pub live: &'a HashMap<String, LiveServer>,
    pub failures: &'a HashMap<String, Failure>,
    pub login_pending: &'a HashSet<String>,
    /// Enabled servers whose connect is currently running and has not failed.
    pub connecting: &'a HashSet<String>,
    /// `getMcpServerOAuthState` by server or account name; absent for a server with no OAuth.
    pub oauth: &'a HashMap<String, Value>,
    pub health: &'a HashMap<String, Health>,
    /// The account a connector used last, `(name, id)`, by connector id.
    pub in_use: &'a HashMap<String, (String, String)>,
    pub google_client: bool,
}

fn transport_label(cfg: &Value) -> String {
    if cfg.get("autoDetect").is_some_and(truthy) {
        return format!("autoDetect:{}", crate::config::auto_detect_target(cfg));
    }
    match transport_kind(cfg) {
        Ok(TransportKind::Stdio) => "stdio",
        Ok(TransportKind::Http) => "http",
        Ok(TransportKind::Sse) => "sse",
        Ok(TransportKind::WebSocket) => "ws",
        Err(_) => "unknown",
    }
    .to_owned()
}

fn server_status(cfg: &Value, live: bool, fail: Option<&Failure>, login_pending: bool, connecting: bool) -> &'static str {
    if cfg.get("enabled") == Some(&Value::Bool(false)) {
        "disabled"
    } else if live {
        "connected"
    } else if login_pending || fail.is_some_and(|f| f.auth_required) {
        "sign-in required"
    } else if fail.is_some() {
        "failed"
    } else if connecting {
        "pending"
    } else {
        "disconnected"
    }
}

fn account_row(input: &StatusInput<'_>, account_cfg: &Value, enabled: bool, in_use: bool) -> Value {
    let name = clean(&account_cfg["name"]);
    let address = gmail_app_password_account(account_cfg);
    let oauth = if address.is_empty() { input.oauth.get(&name) } else { None };
    let health = input
        .health
        .get(&name)
        .cloned()
        .or_else(|| input.failures.get(&name).map(|f| Health { email: String::new(), error: f.msg.clone(), auth_required: f.auth_required }));
    let auth_required = oauth.is_some_and(|o| o["signedIn"] != json!(true)) || health.as_ref().is_some_and(|h| h.auth_required);
    let mut row = Map::new();
    row.insert("name".to_owned(), json!(name));
    if !enabled {
        row.insert("enabled".to_owned(), json!(false));
    }
    if in_use {
        row.insert("inUse".to_owned(), json!(true));
    }
    let who = oauth.and_then(|o| o["account"].as_str()).filter(|a| !a.is_empty()).map(str::to_owned);
    let email = if !address.is_empty() { address.clone() } else { who.or_else(|| health.as_ref().map(|h| h.email.clone())).unwrap_or_default() };
    row.insert("email".to_owned(), json!(email));
    if !address.is_empty() {
        row.insert("appPassword".to_owned(), json!({"account": address}));
    }
    if let Some(oauth) = oauth {
        row.insert("oauth".to_owned(), oauth.clone());
    }
    if account_cfg.get("oauthClientId").and_then(Value::as_str).is_some_and(|s| !mixdog_js::js_trim(s).is_empty()) {
        row.insert("ownClient".to_owned(), json!(true));
    }
    if auth_required {
        row.insert("authRequired".to_owned(), json!(true));
    } else if let Some(error) = health.as_ref().map(|h| h.error.clone()).filter(|e| !e.is_empty()) {
        row.insert("error".to_owned(), json!(error));
    }
    Value::Object(row)
}

/// A scope's recorded connect failure as the failure list Node keeps (`connect.mjs:121-124`): one row named
/// [`GENERIC_FAILURE`], which the status then matches by server name like any other.
pub fn record_scope_failure(failures: &mut HashMap<String, Failure>, recorded: Option<String>) {
    if let Some(msg) = recorded {
        failures.entry(GENERIC_FAILURE.to_owned()).or_insert(Failure { msg, auth_required: false });
    }
}

pub fn status_value(input: &StatusInput<'_>) -> Value {
    let catalog = input.catalog;
    let mut servers: Vec<Value> = catalog.servers.iter().map(|(name, cfg)| configured_row(input, name, cfg)).collect();
    servers.extend(input.live.iter().filter(|(name, _)| !catalog.servers.contains_key(name.as_str())).map(|(name, live)| unconfigured_row(input, name, live)));
    servers.sort_by(|a, b| mixdog_js::locale_compare(a["name"].as_str().unwrap_or_default(), b["name"].as_str().unwrap_or_default()));
    json!({
        "servers": servers,
        "configuredCount": catalog.servers.len(),
        "connectedCount": servers.iter().filter(|r| r["connected"] == json!(true)).count(),
        "failedCount": servers.iter().filter(|r| r["status"] == json!("failed")).count(),
        "warnings": catalog.warnings,
        "declarationErrors": declaration_errors(catalog),
        "googleClient": input.google_client,
    })
}

fn configured_row(input: &StatusInput<'_>, name: &String, cfg: &Value) -> Value {
    let catalog = input.catalog;
    let live = input.live.get(name);
    // A registered server whose connection ended by itself is failed, not connected; its row keeps the
    // tools, capabilities and warnings it had.
    let alive = live.filter(|l| l.connected);
    let fail = input.failures.get(name);
    let entry = catalog.entries.get(name).cloned().unwrap_or(Value::Null);
    let owner = entry.get("owner").filter(|o| !o.is_null());
    let pending = alive.is_none() && input.login_pending.contains(name);
    let stored = if owner.is_some() { Vec::new() } else { accounts_of(cfg) };
    let connector = if owner.is_some() { None } else { connector_of_server(cfg) };
    let record = if stored.is_empty() { None } else { connector.and_then(|c| input.in_use.get(c.id)) };
    let recorded = record.and_then(|(rname, rid)| {
        stored
            .iter()
            .find(|a| clean(&a["name"]) == *rname && !rid.is_empty() && a.get("id").and_then(Value::as_str) == Some(rid.as_str()))
            .map(|a| clean(&a["name"]))
    });
    let in_use = if record.is_some() { recorded } else { stored.iter().find(|a| account_enabled(a)).map(|a| clean(&a["name"])) };
    let accounts: Vec<Value> =
        stored.iter().map(|a| account_row(input, &account_server(cfg, a), account_enabled(a), in_use.as_deref() == Some(clean(&a["name"]).as_str()))).collect();
    let accounts_sign_in = !accounts.is_empty() && accounts.iter().all(|a| a["authRequired"] == json!(true));
    let fail_sign_in = fail.map(|f| Failure { msg: f.msg.clone(), auth_required: f.auth_required || accounts_sign_in });
    let connecting = alive.is_none() && input.connecting.contains(name);
    let status = server_status(cfg, alive.is_some(), fail_sign_in.as_ref(), pending, connecting);
    let auth_required = status == "sign-in required";
    let mut row = Map::new();
    row.insert("name".to_owned(), json!(name));
    row.insert("configured".to_owned(), json!(true));
    row.insert("enabled".to_owned(), json!(cfg.get("enabled") != Some(&Value::Bool(false))));
    row.insert("connected".to_owned(), json!(alive.is_some()));
    row.insert("status".to_owned(), json!(status));
    row.insert("transport".to_owned(), json!(transport_label(cfg)));
    row.insert("toolCount".to_owned(), json!(live.map_or(0, |l| l.tools.len())));
    row.insert("tools".to_owned(), Value::Array(live.map(|l| l.tools.iter().map(|(n, d)| json!({"name": n, "description": d})).collect()).unwrap_or_default()));
    let caps = live.map(|l| &l.capabilities);
    let cap = |key: &str| caps.and_then(|c| c.get(key)).is_some_and(truthy);
    row.insert("capabilities".to_owned(), json!({"tools": cap("tools"), "prompts": cap("prompts"), "resources": cap("resources")}));
    row.insert("error".to_owned(), if auth_required { Value::Null } else { fail.map_or(Value::Null, |f| json!(f.msg)) });
    let mut warnings = entry.get("warnings").and_then(Value::as_array).cloned().unwrap_or_default();
    warnings.extend(live.into_iter().flat_map(|l| l.warnings.iter().map(|w| json!(w))));
    row.insert("warnings".to_owned(), Value::Array(warnings));
    row.insert("source".to_owned(), catalog.sources.get(name).cloned().unwrap_or(json!("config")));
    if auth_required {
        row.insert("authRequired".to_owned(), json!(true));
    }
    if let Some(connector) = connector {
        row.insert("connector".to_owned(), json!(connector.id));
    }
    let oauth = input.oauth.get(name);
    if let Some(oauth) = oauth {
        let mut state = oauth.clone();
        if auth_required && let Some(f) = fail {
            state["lastError"] = json!(f.msg);
        }
        row.insert("oauth".to_owned(), state);
    }
    let address = gmail_app_password_account(cfg);
    if !address.is_empty() {
        row.insert("appPassword".to_owned(), json!({"account": address}));
    }
    if connector.is_some() && cfg.get("oauthClientId").and_then(Value::as_str).is_some_and(|s| !mixdog_js::js_trim(s).is_empty()) {
        row.insert("ownClient".to_owned(), json!(true));
    }
    if !accounts.is_empty() {
        if accounts.iter().any(|a| a["ownClient"] == json!(true)) {
            row.insert("ownClient".to_owned(), json!(true));
        }
        if accounts.len() == 1 {
            if let Some(o) = accounts[0].get("oauth") {
                row.insert("oauth".to_owned(), o.clone());
            }
            if let Some(p) = accounts[0].get("appPassword") {
                row.insert("appPassword".to_owned(), p.clone());
            }
        }
        row.insert("accounts".to_owned(), Value::Array(accounts));
    }
    if let Some(owner) = owner {
        row.insert("owner".to_owned(), owner.clone());
        row.insert("pluginEnabled".to_owned(), entry["pluginEnabled"].clone());
        row.insert("serverEnabled".to_owned(), entry["serverEnabled"].clone());
        if entry["pluginEnabled"] != json!(true) {
            row.insert("disabledReason".to_owned(), json!("plugin disabled"));
        } else if entry["serverEnabled"] != json!(true) {
            row.insert("disabledReason".to_owned(), json!("server disabled"));
        }
    }
    Value::Object(row)
}

fn unconfigured_row(input: &StatusInput<'_>, name: &String, live: &LiveServer) -> Value {
    let mut row = json!({
        "name": name, "connected": live.connected, "warnings": live.warnings, "toolCount": live.tools.len(),
        "tools": live.tools.iter().map(|(n, d)| json!({"name": n, "description": d})).collect::<Vec<_>>(),
        "capabilities": {
            "tools": live.capabilities.get("tools").is_some_and(truthy),
            "prompts": live.capabilities.get("prompts").is_some_and(truthy),
            "resources": live.capabilities.get("resources").is_some_and(truthy),
        },
        "configured": false, "status": "connected",
    });
    if !live.connected
        && let Some(f) = input.failures.get(name)
    {
        row["error"] = json!(f.msg);
    }
    row
}

fn declaration_errors(catalog: &Catalog) -> Vec<Value> {
    catalog
        .plugins
        .values()
        .flat_map(|plugin| {
            plugin["errors"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|error| {
                    let mut row = Map::new();
                    row.insert("plugin".to_owned(), plugin["id"].clone());
                    row.extend(error.as_object().cloned().unwrap_or_default());
                    Value::Object(row)
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

// ── McpRuntime ────────────────────────────────────────────────────────────────────────────

fn without_markers(cfg: &Value) -> Map<String, Value> {
    let mut map = cfg.as_object().cloned().unwrap_or_default();
    for key in ["_mixdogStrictEnv", "_mixdogRootsFollowScope", "_mixdogPlugin"] {
        map.shift_remove(key);
    }
    map
}

#[async_trait]
impl McpRuntime for McpGlue {
    /// A thread addresses the scope its header names while that scope is open (a child names its
    /// parent's, so it reads the parent's servers); no thread is a read of the runtime's own scope, the
    /// one connected at boot ([`McpGlue::connect_runtime_scope`]) and started here if the boot has not yet.
    async fn scope_of_request(&self, thread: Option<&str>) -> Result<Option<String>, String> {
        match thread {
            Some(thread) => Ok(self.surface.thread_scope(thread).await?.filter(|scope| self.scopes.is_open(scope))),
            None => {
                let cwd = self.surface.current_cwd(None).await?;
                self.scopes.start_runtime(&cwd.to_string_lossy()).map(Some).map_err(|error| format!("the runtime's MCP scope: {error}"))
            }
        }
    }

    async fn ensure_thread_scope(&self, thread: &str) -> Result<Option<String>, String> {
        let existing = match self.surface.thread_scope_state(thread).await? {
            ThreadScopeState::Missing => return Err(format!("cannot reconnect MCP: thread \"{thread}\" was not found")),
            ThreadScopeState::Closed => return Err(format!("cannot reconnect MCP: thread \"{thread}\" is closed")),
            ThreadScopeState::Active(existing) => existing,
        };
        if let Some(scope) = existing.as_deref()
            && self.scopes.is_open(scope)
        {
            return Ok(Some(scope.to_owned()));
        }
        let cwd = self.surface.current_cwd(Some(thread)).await?;
        let cwd_text = cwd.to_string_lossy();
        if let Some(scope) = existing.as_deref()
            && self.scopes.start(scope, thread, &cwd_text).is_ok()
        {
            return Ok(Some(scope.to_owned()));
        }
        let fresh = uuid::Uuid::new_v4().to_string();
        if self.scopes.start(&fresh, thread, &cwd_text).is_err() {
            return Err(format!("cannot reconnect MCP: thread \"{thread}\" has no active MCP runtime"));
        }
        struct FreshScopeGuard<'a> {
            scopes: &'a ScopeRuntime,
            scope: Option<String>,
        }
        impl Drop for FreshScopeGuard<'_> {
            fn drop(&mut self) {
                if let Some(scope) = self.scope.take() {
                    self.scopes.release_scope(&scope);
                }
            }
        }
        let mut guard = FreshScopeGuard { scopes: &self.scopes, scope: Some(fresh.clone()) };
        match self.surface.adopt_thread_scope(thread, existing.as_deref(), &fresh).await {
            Ok(Some(adopted)) if adopted == fresh => {
                guard.scope = None;
                Ok(Some(fresh))
            }
            Ok(Some(other)) if self.scopes.is_open(&other) => Ok(Some(other)),
            Ok(_) => Err(format!("cannot reconnect MCP: thread \"{thread}\" has no open MCP scope")),
            Err(reason) => Err(format!("cannot reconnect MCP: {reason}")),
        }
    }

    fn is_scope_open(&self, scope: &str) -> bool {
        self.scopes.is_open(scope)
    }

    async fn catalog(&self) -> Catalog {
        self.resolve_catalog().await
    }

    async fn status(&self) -> Value {
        self.status_now().await
    }

    async fn server_config(&self, name: &str) -> Result<Value, crate::mcp_error_codes::McpFailure> {
        use crate::mcp_error_codes::{McpErrorCode, McpFailure};
        let server_name = clean(&json!(name));
        if server_name.is_empty() {
            return Err(McpFailure::coded(McpErrorCode::NameRequired, "MCP server name is required"));
        }
        let catalog = self.resolve_catalog().await;
        let effective = catalog
            .servers
            .get(&server_name)
            .ok_or_else(|| McpFailure::coded(McpErrorCode::NotConfigured, format!("MCP server not configured: {server_name}")))?;
        let enabled = effective.get("enabled") != Some(&Value::Bool(false));
        let owner = if catalog.sources.get(&server_name) == Some(&json!("plugin")) {
            catalog.entries.get(&server_name).and_then(|e| e.get("owner")).filter(|o| !o.is_null()).cloned()
        } else {
            None
        };
        if let Some(owner) = owner {
            let mut config = without_markers(effective);
            config.shift_remove("enabled");
            return Ok(json!({"name": server_name, "source": "plugin", "enabled": enabled, "owner": owner, "readOnly": true, "config": config}));
        }
        let raw = self.config.agent().get("mcpServers").and_then(|s| s.get(&server_name)).filter(|r| r.is_object()).cloned();
        let raw = raw.ok_or_else(|| McpFailure::plain(format!("MCP server config is unavailable: {server_name}")))?;
        Ok(json!({"name": server_name, "source": catalog.sources.get(&server_name).cloned().unwrap_or(Value::Null), "enabled": enabled, "config": raw}))
    }

    async fn plugins_status(&self) -> Value {
        let admin = Arc::clone(&self.admin);
        let ran = match self.maintenance.submit_wait(&CancellationToken::new(), move |lane| admin.status(lane)).await {
            Ok(handle) => handle.await.map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        match ran {
            Ok(Ok(status)) => status,
            Ok(Err(error)) => json!({"plugins": [], "error": error.0}),
            Err(message) => json!({"plugins": [], "error": message}),
        }
    }

    /// The stored credentials live in the OS store, read per use: there is nothing to warm.
    async fn await_keychain_prewarm(&self) {}

    /// The config is the live actor's: it already carries every edit, this process's and the file's.
    async fn reload_full_config(&self) {}

    async fn oauth_state(&self, cfg: &Value) -> Option<OAuthState> {
        let state = self.oauth_value(cfg).await?;
        Some(OAuthState { signed_in: state["signedIn"] == json!(true), account: state["account"].as_str().unwrap_or_default().to_owned() })
    }

    async fn begin_login(&self, name: &str, options: &Value) -> Result<Value, crate::mcp_error_codes::McpFailure> {
        self.logins.begin(name, options).await
    }

    async fn login_status(&self, flow_id: &str, options: &Value) -> Result<Value, crate::mcp_error_codes::McpFailure> {
        self.logins.status(flow_id, options).await
    }

    async fn cancel_login(&self, flow_id: &str) -> Result<Value, crate::mcp_error_codes::McpFailure> {
        self.logins.cancel(flow_id).await
    }

    async fn complete_login(&self, flow_id: &str, callback_url: &str) -> Result<Value, crate::mcp_error_codes::McpFailure> {
        self.logins.complete(flow_id, callback_url).await
    }

    async fn guard_sign_out(&self, name: &str) -> Box<dyn Send> {
        Box::new(self.logins.cancel_server(name).await)
    }

    async fn clear_oauth(&self, cfg: &Value) -> Result<bool, String> {
        self.runtime_scoped(async {
            let Some(oauth) = self.oauth_of(cfg) else { return Ok(false) };
            let revoked = oauth.sign_out(true).await.map_err(|e| e.to_string());
            // A fallback object holds nothing a later sign-in needs: the next use makes a new one.
            lock(&self.oauths).retain(|_, held| !Arc::ptr_eq(held, &oauth));
            revoked
        })
        .await
    }

    fn forget_account_health(&self, name: &str) {
        self.health.forget(name);
    }

    async fn probe_auth(&self, probe: &Value) -> Result<Value, crate::mcp_error_codes::McpFailure> {
        probe_auth(probe, &self.env).await
    }

    fn tools(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for server in self.live_servers() {
            // A server whose connection ended by itself still lists its tools, as `getMcpTools` does.
            let Some(catalog) = server.catalog() else { continue };
            for entry in &catalog.entries {
                let a = &entry.annotations;
                let mut annotations = Map::new();
                if let Some(v) = &a.title {
                    annotations.insert("title".to_owned(), json!(v));
                }
                for (key, v) in [
                    ("readOnlyHint", a.read_only_hint),
                    ("destructiveHint", a.destructive_hint),
                    ("idempotentHint", a.idempotent_hint),
                    ("openWorldHint", a.open_world_hint),
                ] {
                    if let Some(v) = v {
                        annotations.insert(key.to_owned(), json!(v));
                    }
                }
                out.push(json!({
                    "name": entry.qualified, "description": entry.description, "inputSchema": entry.input_schema,
                    "annotations": annotations, "mcpServerName": server.name(), "mcpToolName": entry.tool,
                }));
            }
        }
        out
    }
}

/// `probeMcpServerAuth`: what authentication an HTTP/SSE server needs, decided without
/// credentials and without a browser (one anonymous request, then OAuth discovery on a 401).
async fn probe_auth(probe: &Value, env: &Env) -> Result<Value, crate::mcp_error_codes::McpFailure> {
    probe_auth_within(probe, env, PROBE_TIMEOUT).await
}

/// One `within` deadline covers the request and the discovery after it (Node's single
/// `AbortSignal.timeout`): a probe that ran out of time is `unreachable`, never "no OAuth sign-in".
async fn probe_auth_within(probe: &Value, env: &Env, within: Duration) -> Result<Value, crate::mcp_error_codes::McpFailure> {
    let kind = probe.get("type").and_then(Value::as_str).unwrap_or_default();
    let raw = probe.get("url").filter(|u| !u.is_null()).map(mixdog_js::value_to_string).unwrap_or_default();
    let url = normalize_url(&expand_env(&raw, env, &mut Vec::new()), false).map_err(crate::mcp_error_codes::McpFailure::from)?;
    if has_configured_auth(probe) {
        return Ok(json!({"auth": "configured"}));
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| crate::mcp_error_codes::McpFailure::plain(e.without_url().to_string()))?;
    match mixdog_rt::time::timeout(within, probe_server(&client, kind, &url)).await {
        Ok(answer) => answer,
        Err(_) => Ok(json!({
            "auth": "unreachable",
            "error": format!("no answer within {}ms", within.as_millis()),
            "errorCode": crate::mcp_error_codes::McpErrorCode::ProbeTimeout.as_str(),
        })),
    }
}

async fn probe_server(client: &reqwest::Client, kind: &str, url: &reqwest::Url) -> Result<Value, crate::mcp_error_codes::McpFailure> {
    let request = if kind == "http" {
        client.post(url.clone()).header("Content-Type", "application/json").header("Accept", "application/json, text/event-stream").body(INITIALIZE_PROBE)
    } else {
        client.get(url.clone()).header("Accept", "text/event-stream")
    };
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            return Ok(json!({
                "auth": "unreachable",
                "error": error.without_url().to_string(),
                "errorCode": crate::mcp_error_codes::McpErrorCode::ProbeUnreachable.as_str(),
            }));
        }
    };
    let status = response.status().as_u16();
    if status == 404 || status >= 500 {
        return Ok(json!({
            "auth": "unreachable",
            "error": format!("HTTP {status}"),
            "errorCode": crate::mcp_error_codes::McpErrorCode::ProbeUnreachable.as_str(),
        }));
    }
    if status != 401 {
        return Ok(json!({"auth": "none"}));
    }
    let header = response.headers().get("www-authenticate").and_then(|h| h.to_str().ok()).map(str::to_owned);
    let challenge = parse_challenge(header.as_deref());
    if let Ok(discovery) = Protocol::new()?.discover(url, challenge.resource_metadata_url.as_deref()).await
        && discovery.authorization_server_metadata.is_some()
    {
        return Ok(json!({"auth": "oauth"}));
    }
    Ok(json!({
        "auth": "none",
        "error": "HTTP 401: the server requires authentication but offers no OAuth sign-in",
        "errorCode": crate::mcp_error_codes::McpErrorCode::ProbeNoOAuth.as_str(),
    }))
}

// ── ExtensionHost ─────────────────────────────────────────────────────────────────────────

/// The [`ExtensionHost`] of the process (`resource-extension-sync.mjs`).
pub struct GlueHost {
    glue: Arc<McpGlue>,
    catalog: Arc<SkillCatalog>,
    skills: OnceLock<Arc<SkillsService>>,
}

impl GlueHost {
    pub fn new(glue: Arc<McpGlue>, catalog: Arc<SkillCatalog>) -> Self {
        Self { glue, catalog, skills: OnceLock::new() }
    }

    /// The skills service answers `skills_status`; it is built after the host it uses.
    pub fn bind_skills(&self, skills: Arc<SkillsService>) {
        let _ = self.skills.set(skills);
    }

    async fn apply_changes(&self, changes: &[(String, bool)]) -> Value {
        for (name, enabled) in changes {
            self.glue.connect_configured(Op::Only(name.clone(), *enabled)).await;
        }
        self.glue.connect_configured(Op::Reconcile).await
    }

    async fn do_announce(&self, kind: &str, invalidate: bool) {
        if invalidate {
            self.catalog.invalidate();
        }
        self.glue.surface.refresh_surface().await;
        if kind == "plugins" {
            self.glue.surface.announce_plugins();
        }
    }
}

#[async_trait]
impl ExtensionHost for GlueHost {
    async fn reconcile_plugins_and_announce(&self) {
        self.glue.connect_configured(Op::Reconcile).await;
        self.announce("plugins").await;
    }

    async fn announce(&self, kind: &str) {
        self.do_announce(kind, kind != "mcp").await;
    }

    async fn announce_without_invalidating(&self, kind: &str) {
        self.do_announce(kind, false).await;
    }

    async fn tool_names(&self) -> Result<Vec<String>, String> {
        self.glue.surface.tool_names().await
    }

    async fn reconnect_mcp_and_announce(&self, only: Option<&str>, enabled: bool, drop: &[String]) -> Value {
        if only.is_some() || !drop.is_empty() {
            let mut changes: Vec<(String, bool)> = drop.iter().map(|n| (n.clone(), false)).collect();
            if let Some(name) = only {
                changes.push((name.to_owned(), enabled));
            }
            let status = self.apply_changes(&changes).await;
            self.do_announce("mcp", false).await;
            return status;
        }
        self.reconnect_all_mcp_and_announce().await
    }

    async fn reconnect_all_mcp_and_announce(&self) -> Value {
        let status = self.glue.connect_configured(Op::Reset).await;
        self.do_announce("mcp", false).await;
        status
    }

    async fn schedule_mcp_toggle(&self, name: &str, enabled: bool) -> Value {
        use futures::FutureExt;
        // Node's `scheduleMcpToggle` (`resource-extension-sync.mjs:56`): the state asked is recorded and a toggle
        // asked while the server's chain runs returns that run, which connects again only when the state asked
        // changed by the end of a connect.
        let run = {
            let mut chains = lock(&self.glue.toggle_chains);
            let chain = chains.entry(name.to_owned()).or_insert(ToggleChain { desired: enabled, running: None });
            chain.desired = enabled;
            // The run is its own task, as Node's promise runs on whoever awaits it: callers that are cancelled do not
            // stall it, so it reaches its cleanup and drops its glue. What the chain stores is only the task's handle.
            chain
                .running
                .get_or_insert_with(|| {
                    let task = tokio::spawn(run_toggle_chain(self.glue.clone(), name.to_owned()));
                    async move { task.await.unwrap_or_else(|error| panic!("the toggle chain ended without an answer: {error}")) }.boxed().shared()
                })
                .clone()
        };
        // A disable would otherwise wait out an explicit sign-in of this server still in flight.
        if !enabled {
            #[cfg(feature = "test-support")]
            self.glue.scopes.cancelling_login(name);
            drop(self.glue.logins.cancel_server(name).await);
        }
        run.await
    }

    /// There is no other runtime in this process to tell.
    async fn publish_mcp_changes(&self, _changes: &[(String, bool)]) {}

    async fn announce_mcp_changes(&self, _changes: &[(String, bool)]) {
        self.do_announce("mcp", false).await;
    }

    async fn connect_configured_mcp(&self, only: &str, enabled: bool) -> Value {
        self.glue.connect_configured(Op::Only(only.to_owned(), enabled)).await
    }

    fn invalidate_skills(&self) {
        self.catalog.invalidate();
    }

    async fn flush_skills_save(&self) {
        self.glue.surface.flush_skills_save().await;
    }

    async fn current_cwd(&self, thread_id: Option<&str>) -> Result<PathBuf, String> {
        self.glue.surface.current_cwd(thread_id).await
    }

    async fn skills_status(&self, thread_id: Option<&str>) -> Value {
        let Some(skills) = self.skills.get() else { return json!({"skills": [], "error": "the skills service is not bound"}) };
        let cwd = match self.glue.surface.current_cwd(thread_id).await {
            Ok(cwd) => cwd,
            Err(error) => return json!({"skills": [], "error": error}),
        };
        match skills.status(&cwd).await {
            Ok(status) => status,
            Err(error) => json!({"skills": [], "error": error}),
        }
    }

    /// Read in the scope the caller's thread addresses: its header's, while open, else none (a session whose
    /// scope was released reads nothing live); no thread is the runtime's scope, once it is connected.
    async fn plugin_mcp_summary(&self, thread_id: Option<&str>) -> Result<Value, String> {
        let scope = self.glue.scope_of_request(thread_id).await?;
        Ok(crate::scope_runtime::with_request_scope(scope, self.glue.plugin_mcp_summary()).await)
    }
}

// ── SecretOps ─────────────────────────────────────────────────────────────────────────────

/// The [`SecretOps`] of the process: the keychain, Gmail's app-password check and the hub's sign-ins.
pub struct GlueSecretOps {
    keychain: KeychainOps,
    glue: Arc<McpGlue>,
}

impl GlueSecretOps {
    pub fn new(store: Arc<dyn mixdog_secrets::SecretStore>, verifier: Arc<dyn GmailVerifier>, glue: Arc<McpGlue>) -> Self {
        Self { keychain: KeychainOps { store, verifier }, glue }
    }
}

#[async_trait]
impl SecretOps for GlueSecretOps {
    async fn save_gmail_app_password(&self, email: &str, password: &str) -> Result<(), crate::mcp_error_codes::McpFailure> {
        self.keychain.save_gmail(email, password).await
    }

    async fn forget_gmail_app_password(&self, email: &str) -> Result<(), String> {
        self.keychain.forget_gmail(email).await
    }

    async fn save_oauth_client_secret(&self, url: &str, secret: &str) -> Result<(), String> {
        self.keychain.save_client_secret(url, secret).await
    }

    async fn clear_oauth(&self, cfg: &Value) -> Result<bool, String> {
        self.glue.clear_oauth(cfg).await
    }

    async fn read_secret(&self, account: &str) -> Result<Option<String>, String> {
        self.keychain.read_secret(account).await
    }

    async fn write_secret(&self, account: &str, value: Option<&str>) -> Result<(), String> {
        self.keychain.write_secret(account, value).await
    }

    fn forget_account_health(&self, name: &str) {
        self.glue.health.forget(name);
    }

    /// The user's servers as the config holds them now, plus the plugin servers of the last catalog.
    fn configured_servers(&self) -> Map<String, Value> {
        let mut servers = self.glue.config.agent().get("mcpServers").and_then(Value::as_object).cloned().unwrap_or_default();
        for (name, cfg) in lock(&self.glue.plugin_servers).iter() {
            servers.entry(name.clone()).or_insert_with(|| cfg.clone());
        }
        servers
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    /// The status shows an unknown `autoDetect` target as its error does: scrubbed.
    #[test]
    fn an_auto_detect_target_is_shown_scrubbed() {
        let cfg = json!({"autoDetect": "https://user:hunter2@host.example/x?token=abc123"});
        let shown = "https://[redacted]@host.example/x?token=[redacted]";
        assert_eq!(transport_label(&cfg), format!("autoDetect:{shown}"));
        let error = McpServerConfig::from_entry("x", &cfg, &Env::new()).unwrap_err().to_string();
        assert_eq!(error, format!("Unknown autoDetect target: \"{shown}\""));
    }

    fn sign_in_servers(enabled: bool) -> Map<String, Value> {
        json!({"linear": {"connector": "linear", "enabled": enabled, "url": "https://mcp.linear.app/mcp", "accounts": [
            {"name": "work", "url": "https://mcp.linear.app/mcp", "enabled": false},
            {"name": "home", "url": "https://mcp.linear.app/mcp"},
        ]}, "plain": {"url": "https://x.example/mcp", "enabled": false}})
        .as_object()
        .cloned()
        .unwrap()
    }

    #[test]
    fn a_sign_in_refuses_a_disabled_account_or_parent() {
        use crate::mcp_error_codes::{McpErrorCode, McpFailure};
        let servers = sign_in_servers;
        assert_eq!(disabled_for_sign_in(&servers(true), "work"), Some(McpFailure::coded(McpErrorCode::Disabled, "MCP server is disabled: work")));
        assert_eq!(disabled_for_sign_in(&servers(true), "home"), None);
        assert_eq!(disabled_for_sign_in(&servers(false), "home"), Some(McpFailure::coded(McpErrorCode::Disabled, "MCP server is disabled: linear")));
        assert_eq!(disabled_for_sign_in(&servers(true), "plain"), Some(McpFailure::coded(McpErrorCode::Disabled, "MCP server is disabled: plain")));
    }

    #[test]
    fn a_sign_in_target_is_read_again_and_refuses_an_account_switched_off_meanwhile() {
        use crate::mcp_error_codes::{McpErrorCode, McpFailure};
        let servers = sign_in_servers;
        let (account, named) = sign_in_target(&servers(true), "home").unwrap();
        assert_eq!(account.map(|a| a.server_name).as_deref(), Some("linear"));
        assert_eq!((named["name"].as_str(), named["url"].as_str()), (Some("home"), Some("https://mcp.linear.app/mcp")));
        let mut switched_off = servers(true);
        switched_off["linear"]["accounts"][1]["enabled"] = json!(false);
        assert_eq!(sign_in_target(&switched_off, "home").err(), Some(McpFailure::coded(McpErrorCode::Disabled, "MCP server is disabled: home")));
        assert_eq!(sign_in_target(&servers(true), "gone").err(), Some(McpFailure::coded(McpErrorCode::NotConfigured, "MCP server not configured: gone")));
    }

    /// The server answers the first request with a 401 and then never answers: the discovery that
    /// follows runs out of the one deadline, which is "no answer", not "offers no OAuth sign-in".
    #[tokio::test]
    async fn a_discovery_that_times_out_is_unreachable_not_no_oauth() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            let mut first = true;
            while let Ok((mut stream, _)) = listener.accept().await {
                if first {
                    first = false;
                    let mut buffer = [0u8; 4096];
                    let _ = stream.read(&mut buffer).await;
                    let _ = stream.write_all(b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                } else {
                    held.push(stream);
                }
            }
        });
        let probe = json!({"type": "http", "url": format!("http://127.0.0.1:{port}/mcp")});
        let answer = probe_auth_within(&probe, &Env::new(), Duration::from_millis(500)).await.unwrap();
        assert_eq!(answer, json!({"auth": "unreachable", "error": "no answer within 500ms", "errorCode": "MCP_PROBE_TIMEOUT"}));
    }

    #[tokio::test]
    async fn probe_auth_emits_typed_url_validation_codes() {
        let env = Env::new();
        let creds = probe_auth_within(&json!({"type": "http", "url": "https://u:p@example.com/mcp"}), &env, Duration::from_millis(50)).await.unwrap_err();
        assert_eq!(creds.code, Some(crate::mcp_error_codes::McpErrorCode::UrlCredentials));
        let insecure = probe_auth_within(&json!({"type": "http", "url": "http://example.com/mcp"}), &env, Duration::from_millis(50)).await.unwrap_err();
        assert_eq!(insecure.code, Some(crate::mcp_error_codes::McpErrorCode::InsecureUrl));
        let invalid = probe_auth_within(&json!({"type": "http", "url": "not a url"}), &env, Duration::from_millis(50)).await.unwrap_err();
        assert_eq!(invalid.code, Some(crate::mcp_error_codes::McpErrorCode::InvalidUrl));
    }
}
