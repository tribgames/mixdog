//! The composition of the turn path: the run factory over the host services, bound to the session
//! directory that owns it. The directory's own dependencies (`SessionDeps`: store, codec, feeds,
//! transcript, goals, review, ...) are WP-SESSION's rows and arrive as a closure over the run factory,
//! because the directory owns the factory that owns the services that read the directory.

use std::sync::{Arc, Weak};

use mixdog_agent::compact::blob_reads::BlobReads;
use mixdog_agent::env::Clock;
use mixdog_core_api::domain::fs::FileService;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_services::effort_judge::judge::EffortJudgeModel;
use mixdog_tools::policy::{ConnectorPermissions, ToolPolicy, ToolResolver};

use super::assemble::{HostRunParts, HostServices};
use super::factory::RunHostFactory;
use super::host_seams::{DirectoryParts, HostSeams, SeamParts};
use super::prewarm::StartupProbes;
use super::reactions::ReactionTargets;
use super::settings::SettingsSources;
use mixdog_core_ports::ports::gate::GateEnv;
use mixdog_core_ports::ports::route_facts::RouteFacts;
use mixdog_core_prompt::prompt::probes::StartupObservations;
use mixdog_core_session::session::RunFactory;
use mixdog_core_session::session::SessionDeps;
use mixdog_core_session::session::SessionDirectory;

/// What the turn assembly is made of; `HostServices` less the directory.
pub struct HostParts {
    /// What a route's provider is, an agent's route included.
    pub facts: Arc<dyn RouteFacts>,
    pub clock: Arc<dyn Clock>,
    pub files: Arc<dyn FileService>,
    pub processes: Arc<dyn ProcessManager>,
    pub io: ToolIo,
    pub policy: Arc<ToolPolicy>,
    pub connectors: Arc<dyn ConnectorPermissions>,
    pub resolver: Arc<dyn ToolResolver>,
    pub gate_env: Arc<dyn GateEnv>,
    /// Where a run restored from a queued routine marks itself.
    pub unattended: Arc<super::unattended::UnattendedRunRegistry>,
    pub approvals: Arc<dyn super::run_approvals::RunApprovals>,
    pub blobs: Arc<dyn BlobReads>,
    /// The one table the react tool (`SessionReactions`) records into.
    pub reaction_targets: Arc<ReactionTargets>,
    pub reuses: Arc<super::result_reuse::LiveReuses>,
    pub effort_judge: Option<Arc<EffortJudgeModel>>,
    pub side: super::side_requests::SideRequests,
    /// The source of a thread's next request, bound to the directory and the assembly here.
    pub next: Arc<super::next_request_source::NextRequestSource>,
    pub seams: SeamParts,
    pub settings: SettingsSources,
    pub probes: Arc<StartupProbes>,
    pub observed: Arc<StartupObservations>,
    /// The runtime's shell control, which the progress watchdog's stop reaps the turn's shells through.
    pub shells: Option<Arc<mixdog_tools::exec::ShellControl>>,
    /// The session's provider tool exclusions: the turns record into it, and the session catalog's
    /// tool surfaces (`SessionCatalog::new`'s `exclusions`) read the same value.
    pub exclusions: Arc<mixdog_core_session::session::SessionToolExclusions>,
    /// The settings reconcile each turn starts with, bound by the composition once the surface host exists.
    pub turn_settings: Arc<super::turn_settings::LateTurnSettings>,
    /// The runtime liveness map the runs write (TurnLiveness); TurnPath::liveness hands the same Arc to its readers.
    pub liveness: Arc<mixdog_services::task_reports::runtime_state::RuntimeLiveness>,
    /// The registry the runs register their turn in and the hosted web search reports its spend to (`SenderDeps.sinks`: the same Arc).
    pub search_usage: Arc<mixdog_tools::web::NativeSearchUsageSinks>,
    /// The agents that run turns outside the loop; `None` runs every turn in it.
    pub outside: Option<Arc<dyn super::factory::OutsideAgents>>,
    /// Where a call new user input moves out of the foreground goes on; `None` keeps every call in the foreground.
    pub background: Option<mixdog_agent::tools::ToolBackground>,
}

/// The session directory over `deps`, whose `runs` is the real run factory.
pub fn build_directory(
    host: HostParts,
    deps: impl FnOnce(Arc<dyn RunFactory>) -> SessionDeps,
    late: impl FnOnce(&Arc<SessionDirectory>, &Arc<dyn RouteFacts>) -> DirectoryParts,
) -> Arc<SessionDirectory> {
    let mut bound = None;
    let facts = host.facts.clone();
    let directory = Arc::new_cyclic(|directory: &Weak<SessionDirectory>| {
        let HostParts {
            facts,
            clock,
            files,
            processes,
            io,
            policy,
            connectors,
            resolver,
            gate_env,
            unattended,
            approvals,
            blobs,
            reaction_targets,
            reuses,
            effort_judge,
            side,
            next,
            seams,
            settings,
            probes,
            observed,
            shells,
            exclusions,
            turn_settings,
            liveness,
            search_usage,
            outside,
            background,
        } = host;
        let services = HostServices {
            outside,
            background,
            facts,
            clock,
            files,
            processes,
            io,
            policy,
            connectors,
            resolver,
            gate_env,
            unattended,
            approvals,
            blobs,
            reaction_targets,
            reuses,
            directory: directory.clone(),
            effort_judge,
            side,
            seams: bound.insert(Arc::new(HostSeams::new(seams))).clone(),
            settings,
            probes,
            observed,
            shells,
            exclusions,
            turn_settings,
        };
        let parts = Arc::new(HostRunParts::new(services));
        next.bind(directory.clone(), parts.clone());
        let runs: Arc<dyn RunFactory> = Arc::new(RunHostFactory::new(liveness, search_usage, parts));
        SessionDirectory::new(Arc::new(deps(runs)))
    });
    if let Some(seams) = bound {
        // Bound exactly once, here.
        let _ = seams.bind(late(&directory, &facts));
    }
    directory
}
