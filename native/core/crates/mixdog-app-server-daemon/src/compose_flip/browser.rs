//! The browser engine and the host commands the pool's browser tools run over: the desktop channel, its replies redacted, and the
//! runtime-only secret actions served by the fill.

use std::sync::Arc;

use mixdog_core::run_host::compose_parts::LateDirectory;
use mixdog_core_config::config::Config;

use super::Built;

/// The host's one instance of each part the browser engine and its approvals hold.
pub(super) struct BrowserInputs<'a> {
    pub config: &'a Config,
    pub late: &'a Arc<LateDirectory>,
    pub blobs: &'a mixdog_store::blobs::BlobStore,
    pub browser_timing: Option<mixdog_tools::desktop::host::BrowserTimingLog>,
    pub card_holds: &'a Arc<mixdog_core_session::session::secret_input::CardHolds>,
    pub fill: &'a Arc<mixdog_core_session::session::secret_input::SecretFill>,
    pub redactor: &'a Arc<dyn mixdog_core_session::session::secret_input::Redact>,
    pub grants: &'a Arc<mixdog_tools::policy::FileGrantStore>,
    pub session_grants: &'a Arc<mixdog_tools::policy::SessionGrantRegistry>,
    pub definition_names: &'a Arc<mixdog_core::run_host::member_names::DefinitionNames>,
    pub held_requests: &'a Arc<crate::held_requests::HeldRequests>,
    pub takeover: &'a Arc<crate::takeover_port::CoreTakeover>,
    pub unattended: &'a Arc<mixdog_core::run_host::unattended::UnattendedRunRegistry>,
}

pub(super) struct BrowserParts {
    pub run_gates: Arc<crate::compose_browser_engine::RunGates>,
    pub engine_catalog: Arc<std::sync::OnceLock<Arc<mixdog_store::sqlite::SqliteStore>>>,
    pub engine: Arc<mixdog_browser_engine::runner::runner::BrowserEngine>,
    pub engine_sink: Arc<dyn mixdog_browser_engine::EngineSink>,
    pub pool_host: Arc<dyn mixdog_tools::desktop::host::HostCommands>,
}

pub(super) fn build_browser(b: &Built, inputs: BrowserInputs<'_>) -> BrowserParts {
    let BrowserInputs {
        config,
        late,
        blobs,
        browser_timing,
        card_holds,
        fill,
        redactor,
        grants,
        session_grants,
        definition_names,
        held_requests,
        takeover,
        unattended,
    } = inputs;
    // Browser/handoff host: the desktop channel, its replies redacted, and the runtime-only secret actions served by the fill (compose-seams.md 'secret redaction in tool replies').
    let browser_channel = match browser_timing.clone() {
        Some(timing) => mixdog_tools::desktop::host::ChannelHostCommands::with_timing(b.host.clone(), timing),
        None => mixdog_tools::desktop::host::ChannelHostCommands::new(b.host.clone()),
    };
    // The browser engine (s4-engine-runner, s4-tool-adapter, s4-core-events-service): its host lane over the desktop channel, the one blob
    // store, the frame files, the one secret fill, the core takeover and the one approval path. It runs a Browser Use action only when the
    // connected desktop serves `browserEngine` (`EngineHostCommands`); any other desktop is sent `host/browser/command` as before.
    let run_gates = Arc::new(crate::compose_browser_engine::RunGates::new(Arc::new(crate::held_requests::HeldGates(held_requests.clone())))); // every run's approval gate (the held layer in front of the session's port), kept while the run holds it: a bridge command raises its card on its session's running turn
    let engine_catalog: Arc<std::sync::OnceLock<Arc<mixdog_store::sqlite::SqliteStore>>> = Arc::default(); // bound once the session catalog is opened (below)
    let engine_blobs: Arc<dyn mixdog_browser_engine::BlobPort> =
        Arc::new(crate::compose_browser_engine::StoreBlobPort { blobs: blobs.clone(), lane: b.tokens.interactive_io });
    let engine_files: Arc<dyn mixdog_browser_engine::FilePort> = Arc::new(crate::compose_browser_engine::EngineFiles { lane: b.tokens.interactive_io });
    let engine_lane = Arc::new(mixdog_browser_engine::lane::host_lane::HostLane::new(b.host.clone(), engine_blobs.clone()));
    let engine = Arc::new(mixdog_browser_engine::runner::runner::BrowserEngine::new(
        engine_lane.clone(),
        mixdog_browser_engine::runner::runner::EnginePorts {
            mirror: engine_lane.mirror().clone(),
            hold: engine_lane.hold().clone(),
            approvals: mixdog_tools::desktop::browser_bridge_run::BridgeApprovals::new(
                Arc::new(
                    mixdog_tools::desktop::browser_approval::BrowserApprovals::new_inner(
                        grants.clone(),
                        Arc::new(crate::compose_browser_engine::BrowserApprovalContext {
                            late: late.clone(),
                            allow_all: Arc::new(mixdog_core::run_host::mcp_seams::ConfigAllowAll(config.clone())),
                            session_grants: session_grants.clone(),
                            card_holds: card_holds.clone(),
                            names: definition_names.clone(),
                            catalog: engine_catalog.clone(),
                            run_gates: run_gates.clone(),
                            unattended: unattended.clone(),
                        }),
                        engine_files.clone(),
                    )
                    .with_io_lane(b.tokens.interactive_io)
                    .with_snapshot_capturer(Arc::new(mixdog_tools::desktop::browser_approval::HostApprovalSnapshotCapturer::new(
                        engine_lane.clone(),
                        b.tokens.cpu_interactive,
                    ))),
                ),
                grants.clone(),
                session_grants.clone(),
            ),
            takeover: takeover.clone(),
            blobs: engine_blobs,
            files: engine_files,
            secrets: Arc::new(crate::compose_browser_engine::FillSecretGuard { fill: fill.clone(), redactor: redactor.clone() }),
            approval_policy: crate::compose_browser_engine::action_policy(&*b.env),
            urls: crate::compose_browser_engine::url_policy(&*b.env),
            frame_dir: crate::compose_browser_engine::frame_dir(&b.data_dir),
        },
    ));
    // `downloads` with `attach: true` reads the completed download through the core.
    engine.set_download_files(Arc::new(crate::compose_browser_engine::EngineFiles { lane: b.tokens.interactive_io }));
    // What the desktop pushes reaches the engine's facts memory first, then the lane's sink (`host/browser/events`, `page/facts`, `userInput`, host gone).
    let engine_sink = engine.sink(Arc::new(mixdog_browser_engine::lane::sink::EngineSinkImpl::new(engine_lane.mirror().clone(), engine_lane.hold().clone())));
    let pool_host: Arc<dyn mixdog_tools::desktop::host::HostCommands> = Arc::new(mixdog_core_session::session::secret_input::SecretHostCommands::new(
        Arc::new(mixdog_core_session::session::secret_input::RedactingHostCommands::new(
            match browser_timing {
                Some(timing) => mixdog_tools::desktop::browser_engine::EngineHostCommands::with_timing(browser_channel, engine.clone(), b.host.clone(), timing),
                None => mixdog_tools::desktop::browser_engine::EngineHostCommands::new(browser_channel, engine.clone(), b.host.clone()),
            }
            // Browser Use switched off in Settings fails the next command, and one in flight, as Node's `setBridgeEnabled(false)` did.
            .switched(crate::compose_browser_engine::ConfigBrowserSwitch::new(config.clone())),
            redactor.clone(),
        )),
        fill.clone(),
    ));
    BrowserParts { run_gates, engine_catalog, engine, engine_sink, pool_host }
}
