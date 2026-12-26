//! The built-in file, process, git and web tools (prompt-seed-1 §2) the tool pool takes after `orch::register::tools`.
//!
//! Node's `BUILTIN_TOOLS` in its order (`builtin-tools.mjs:95`: read, edit, shell, git, github, task, grep, glob, find, list) less `git` and `github`, whose
//! work runs in the shell (`worktree` keeps the managed worktrees), then `PATCH_TOOL_DEFS` (`apply_patch`), then the web defs
//! (`collectStandaloneToolDefs`: web_search, web_fetch, local_fetch, image_fetch), after `code_graph`; the surfaces sort them into route order (`session_tools::route_rank`).
//! `read`, `edit` and `apply_patch` share the ONE `ReadState`; `shell` and `task` the ONE `ExecRuntime`; `worktree` the ONE `Worktrees`.
//! Not here: `recall` and `memory`, which have no `Tool` implementation anywhere in the tree.

use std::sync::Arc;

use mixdog_core_config::config::Config;

use super::Built;
use crate::compose::ComposeError;

/// The host's one instance of each part the built-in tools hold.
pub(super) struct BuiltinToolInputs<'a> {
    pub config: &'a Config,
    pub build_version: &'a String,
    pub read_state: &'a Arc<mixdog_tools::fs::ReadState>,
    pub worktrees: &'a Arc<mixdog_scm::worktree::manager::Worktrees>,
    pub worktree_sessions: &'a Arc<dyn mixdog_scm::worktree::maintenance::SessionSource>,
    pub live_ids: &'a Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    pub late_workspaces: &'a Arc<crate::late_session::LateWorkspaces>,
    pub job_board: &'a mixdog_agent::agent_tool::board::JobBoard,
    pub call_board: &'a mixdog_agent::agent_tool::board::JobBoard,
    pub thread_callers: &'a Arc<mixdog_core::run_host::tool_pool::callers::ThreadCallers>,
    pub routes: &'a Arc<mixdog_core_session::session::route_cell::SessionRoutes>,
    pub provider_facts: &'a Arc<dyn mixdog_core_domains::domains::ai_admin::chain::RouteFacts>,
    pub broker: &'a Arc<mixdog_ai::broker::ModelBroker>,
    pub sessions: &'a Arc<dyn mixdog_core::run_host::process::SessionHeaders>,
    pub usage_sink: &'a Arc<dyn mixdog_ai::registry::accounting::UsageSink>,
    pub account_store: &'a mixdog_ai::accounts::AccountStore,
    pub agy_ephemeral_deps: crate::acp_tools::NativeAgyEphemeralDeps,
    pub acp_agents: &'a Arc<mixdog_acp::agents::Agents>,
}

/// Pushes the built-in tools onto `tool_pool`; returns the hosted search's usage sinks (`TurnPathParts.search_usage`).
pub(super) fn push_builtin_tools(
    b: &Built,
    tool_pool: &mut Vec<Arc<dyn mixdog_core_api::domain::tool::Tool>>,
    inputs: BuiltinToolInputs<'_>,
) -> Result<Arc<mixdog_tools::web::NativeSearchUsageSinks>, ComposeError> {
    let BuiltinToolInputs {
        config,
        build_version,
        read_state,
        worktrees,
        worktree_sessions,
        live_ids,
        late_workspaces,
        job_board,
        call_board,
        thread_callers,
        routes,
        provider_facts,
        broker,
        sessions,
        usage_sink,
        account_store,
        agy_ephemeral_deps,
        acp_agents,
    } = inputs;
    let ext_pool: Arc<dyn mixdog_core_api::domain::ext::ExtPool> = b.ext_host.clone();
    let image_resizer: Arc<dyn mixdog_core_api::domain::ext::ImageResizer> = Arc::new(mixdog_exthost::ExtImageCodec::new(ext_pool.clone()));
    tool_pool.push(Arc::new(mixdog_tools::fs::ReadTool::new(Some(ext_pool), Some(image_resizer)).with_state(read_state.clone())));
    tool_pool.push(Arc::new(mixdog_tools::fs::EditTool::new().with_state(read_state.clone())));
    tool_pool.push(Arc::new(mixdog_tools::fs::WriteTool::new().with_state(read_state.clone())));
    // The shell is shared, so the foreign command names (`bash`, `run`) run the same tool.
    let shell = Arc::new(mixdog_tools::exec::ShellTool::new(b.exec.clone()));
    tool_pool.extend(mixdog_tools::exec::ForeignShellTool::of(&shell));
    tool_pool.push(shell);
    // Git runs in the shell; the managed worktrees are the deferred `worktree` tool's.
    tool_pool.push(Arc::new(mixdog_tools::git::WorktreeTool::new().with_worktrees(Arc::new(mixdog_tools::git::WorktreeServices {
        worktrees: worktrees.clone(),
        stored: worktree_sessions.clone(),
        live: {
            let ids = live_ids.clone();
            Arc::new(move || ids().into_iter().collect())
        },
        sessions: late_workspaces.clone(), // bound right after `SessionWorkspaces` is built; in `verify_bound`
    }))));
    // `task` also lists, reads, waits for and cancels the agent tasks (the job board's rows), as Node's did, and the tool calls
    // that went on in the background.
    tool_pool.push(Arc::new(
        mixdog_tools::exec::TaskTool::new(b.exec.clone())
            .with_agent_tasks(Arc::new(job_board.clone()))
            .with_agent_tasks(Arc::new(call_board.clone()))
            .with_leads(thread_callers.clone()),
    ));
    tool_pool.push(Arc::new(mixdog_tools::fs::GrepTool::new().with_state(read_state.clone())));
    tool_pool.push(Arc::new(mixdog_tools::fs::GlobTool::new()));
    tool_pool.push(Arc::new(mixdog_tools::fs::FindTool::new()));
    tool_pool.push(Arc::new(mixdog_tools::fs::ListTool::new()));
    tool_pool.push(Arc::new(mixdog_tools::fs::ApplyPatchTool::new().with_state(read_state.clone())));
    // The web tools over one `WebService`: pages render in the shared render browser, and the page and search caches persist in `cache.local.json` of the data directory (`web-search/lib/config.mjs`).
    // `search` stays unset: the hosted search needs a `SearchHost` (the live Main route and the asking session), which has no implementation in the tree yet, so `web_search` answers Node's
    // "web search provider unavailable" (`web/search.rs`); `web_fetch`, `local_fetch` and `image_fetch` do not depend on it.
    let web_lanes = mixdog_tools::web::WebLanes { extract: b.tokens.cpu_interactive, dns: b.tokens.interactive_io };
    let page_extractor: Arc<dyn mixdog_tools::web::PageExtractor> = Arc::new(mixdog_tools::web::HostExtractor::new(b.ext_host.clone()));
    let page_renderer: Arc<dyn mixdog_tools::web::PageRenderer> =
        mixdog_tools::web::BrowserRenderer::extracting_with(Arc::new(b.ext_host.render_browser()), build_version, web_lanes, page_extractor.clone())
            .map_err(|e| ComposeError::Config(format!("the web page renderer could not be built: {e}")))?;
    let mut web_config = mixdog_tools::web::WebConfig::new(build_version.clone(), web_lanes);
    web_config.renderer = Some(page_renderer);
    web_config.extractor = Some(page_extractor);
    web_config.cache_file = Some(mixdog_tools::web::CacheFile { path: b.data_dir.join("cache.local.json"), lane: b.tokens.maintenance_io });
    // The hosted web search (`createNativeWebSearch`, `boot/providers.mjs:201-222`): one host for every thread; the asking thread picks the route cell and the session.
    let search_host = Arc::new(mixdog_core_domains::domains::ai_admin::web_search_host::RegistrySearchHost {
        cells: routes.clone() as Arc<dyn mixdog_core_ports::ports::route::LiveRoute>, // the route cell of every conversation (the one `routes`)
        config: config.clone(),
        catalog: b.catalog.clone(),
        facts: provider_facts.clone(),
        spend_owner: {
            let sessions = sessions.clone();
            Arc::new(move |session| mixdog_core::run_host::accounting_scope::spend_owner(sessions.as_ref(), session))
        },
    });
    let search_usage = mixdog_tools::web::NativeSearchUsageSinks::new();
    let search_sender = mixdog_tools::web::ProviderSearchSender::with_acp(
        search_host.clone(),
        mixdog_tools::web::SenderDeps {
            broker: broker.clone(), // the one broker (`broker.admission()` lanes, shared with the main sends)
            pricing: Arc::new(mixdog_ai::catalog::CatalogPricing(b.catalog.clone())),
            ledger: Some(usage_sink.clone()), // the one ledger source, asked per row
            sinks: search_usage.clone(),      // the registry the runs register their turn in (`TurnPathParts.search_usage`)
            lane: mixdog_tools::web::SenderDeps::default_lane(broker),
            account: Arc::new(account_store.clone()), // the roster each row's account is read from
            now: mixdog_tools::web::SenderDeps::system_clock(),
        },
        crate::acp_tools::NativeAgySearchBackend::new(agy_ephemeral_deps, mixdog_acp::search::AgentWebSearch::new(acp_agents.clone())),
    );
    let hosted_search: Arc<dyn mixdog_tools::web::NativeWebSearch> = mixdog_tools::web::HostedWebSearch::with_instructions(
        mixdog_tools::web::ConfiguredSearchRoutes::new(search_host),
        search_sender,
        Arc::new(mixdog_core::run_host::builtin_agent_prompt::BuiltinAgentPrompt::web_search(b.data_dir.clone(), b.tokens.interactive_io)),
    );
    web_config.search = Some(hosted_search);
    let web = mixdog_tools::web::WebService::new(web_config).map_err(|e| ComposeError::Config(format!("the web tools could not be built: {e}")))?;
    tool_pool.extend(web.tools());
    Ok(search_usage)
}
