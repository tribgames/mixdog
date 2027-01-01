// Session capability names the renderer may invoke and their request/result shapes.
import type { SessionSnapshot } from './contract-session';
import { DESKTOP_IMPORT_CAPABILITIES, DESKTOP_IMPORT_READ_CAPABILITIES } from './contract-import';
import { DESKTOP_WORKTREE_CAPABILITIES, DESKTOP_WORKTREE_READ_CAPABILITIES } from './contract-worktree';
import { DESKTOP_NETWORK_PROXY_CAPABILITIES, DESKTOP_NETWORK_PROXY_READ_CAPABILITIES } from './contract-network-proxy';

export const DESKTOP_CAPABILITIES = [
  'restoreQueued',
  // prioritizeQueued(queuedId, turnId): the queued prompt goes into the running turn at its next step
  // (`turn/steer`), with no interrupt.
  'prioritizeQueued',
  'rewindToItem',
  'previewUndo',
  'undoToPoint',
  'abandonUndo',
  'retryFailedTurn',
  'setEffort',
  'setToolMode',
  'getAutoClear',
  'setAutoClear',
  'getUpdateSettings',
  'setAutoUpdate',
  'checkForUpdate',
  'runUpdateNow',
  'getUpdateStatus',
  'getProfile',
  'setProfile',
  'getCompactionSettings',
  'setCompactionSettings',
  'getRecapSettings',
  'setRecapEnabled',
  'getSessionTitleSettings',
  'setAiSessionTitles',
  'getCacheWarmingSettings',
  // setCacheWarmingEnabled(enabled): prompt-cache warming on or off.
  'setCacheWarmingEnabled',
  'getHeartbeatSettings',
  'setHeartbeatEnabled',
  // setHeartbeatInterval(minutes): minutes between Mixy's heartbeat checks, one of a fixed set.
  'setHeartbeatInterval',
  'noteUserInput',
  'noteDraftProviders',
  'getReactionSettings',
  'setReactionsEnabled',
  'getToolModuleSettings',
  'setWebSearchEnabled',
  'setInstructionFiles',
  'setAutoEffortBase',
  'setAutoEffortJudge',
  'setMemoryToolsEnabled',
  'getDeveloperSettings',
  'setDeveloperOption',
  'setBuiltinToolEnabled',
  'installBuiltinFeature',
  'getTidyEngineStatus',
  'getTidyInstallStatus',
  'installLocalProviderModel',
  'startLocalProviderInstallation',
  'cancelLocalProviderInstallation',
  'discardLocalProviderInstallation',
  'setLocalProviderIdleTtl',
  'setLocalProviderContext',
  'getLocalProviderModelDetails',
  'startLocalProviderModelMaintenance',
  'deleteLocalProviderModel',
  'checkLocalProviderRuntimeUpdate',
  'installLocalProviderRuntimeUpdate',
  'revertLocalProviderRuntime',
  'getVoiceStatus',
  'toggleVoice',
  'setVoiceVocabulary',
  'claimSetupRequest',
  'isSetupRequestActive',
  'completeSetupRequest',
  'agentControl',
  // /stop: `listStoppableShellJobs()` → `{ jobs: [{ taskId, command }] }` of this
  // session's background shells; `stopShellJobs()` → `{ stopped, stopping }`.
  'listStoppableShellJobs',
  'stopShellJobs',
  // /shells: `listShellJobs()` → `{ jobs: [{ taskId, command, terminationUnconfirmed? }] }`;
  // `releaseShellJob(taskId)` → `{ released, error? }`.
  'listShellJobs',
  'releaseShellJob',
  'goalControl',
  'toolsStatus',
  'getSystemShell',
  'setSystemShell',
  'mcpStatus',
  'getMcpServerConfig',
  'reconnectMcp',
  'addMcpServer',
  // addConnectorAccount({ connector, key?, email?, appPassword?, oauthClientId?,
  // oauthClientSecret? }) → `{ name, account, status }`: one more account of any
  // catalog connector, inside its one server (a sign-in service's account then
  // signs in with beginMcpOAuthLogin(account)).
  'addConnectorAccount',
  'saveMcpServer',
  'removeMcpServer',
  'setMcpServerEnabled',
  'beginMcpOAuthLogin',
  'getMcpOAuthLoginStatus',
  'cancelMcpOAuthLogin',
  'completeMcpOAuthLogin',
  'signOutMcpServer',
  'probeMcpServerAuth',
  'getDisabledSkills',
  'setDisabledSkills',
  // setSkillEnabled(key, enabled): one source's skill (`<sourceKey>:<name>`) on or off.
  'setSkillEnabled',
  'setExtensionScope',
  'skillsStatus',
  'skillContent',
  'addSkill',
  'saveSkill',
  'removeSkill',
  'reloadSkills',
  'pluginsStatus',
  'reloadPlugins',
  'addPlugin',
  'updatePlugin',
  'setPluginEnabled',
  'removePlugin',
  'enablePluginMcp',
  'contextStatus',
  'inheritancePreflight',
  'getSessionReviewDiff',
  'getSessionReviewFilePatch',
  'getTurnReviewDiff',
  'getTurnReviewFilePatch',
  'revertTurnReview',
  'revertTurnReviewFile',
  'getTurnChanges',
  'revertTurnChanges',
  'reapplyTurnChanges',
  'clearSessionChangeHistory',
  'memoryControl',
  'recall',
  'runDoctor',
  'repairDoctor',
  'compact',
  // /btw: `askSide(question)` answers `{ text }` from the conversation while a
  // turn keeps running (never written to the transcript); `cancelSide()` aborts it.
  'askSide',
  'cancelSide',
  'listPresets',
  'setModel',
  // setRoute({ provider, model, effort?, fast?, applyToCurrentSession, keepMainModel }): the picker's one route write
  // (`route/set`); the answer is the session's state after it.
  'setRoute',
  'getWebSearchRoute',
  'listWebSearchModels',
  'setWebSearchRoute',
  'listAgents',
  'listWorkflows',
  'getOutputStyle',
  'listOutputStyles',
  'setOutputStyle',
  'setWorkflow',
  'getOrchestrationMode',
  'getConfiguredOrchestrationMode',
  'setOrchestrationMode',
  'getTheme',
  'setTheme',
  'transcribeAudio',
  'prepareTranscription',
  'resizeImage',
  'stageAttachmentOriginal',
  'imageRecovery',
  'setAgentRoute',
  'getWorkflowPack',
  'saveWorkflowPack',
  'createWorkflow',
  'deleteWorkflow',
  'getAgentDefinition',
  'listInstructionFiles',
  'getInstructionFile',
  'getHarnessMeta',
  'previewHarness',
  'previewModelRuleMatches',
  'listHarnessTools',
  'archivedAgentIdentities',
  'getAgentAvatarImage',
  'getAgentConnectors',
  'listConnectorTools',
  'setAgentConnectors',
  // Connector switches ("사용할 커넥터"): `[{ id, enabled }]` per installed
  // connector; every one is on unless switched off for the agent / project.
  'setAgentConnectorEnabled',
  'setAgentConnectorToolPermission',
  'getProjectConnectors',
  'setProjectConnectorEnabled',
  'getProjectUndoSnapshots',
  'clearProjectUndoSnapshots',
  // getAgentAlwaysAllowedTools(agentId) → `[{ connector, tool }]` the agent runs
  // without asking; setAgentConnectorToolPermission(…, 'needs_approval') turns one back.
  'getAgentAlwaysAllowedTools',
  // getAgentConnectorTools(agentId) → `[{ connector, tool, permission, explicit }]`: every tool
  // with its own effective permission (the profile's per-tool editor; the write is
  // setAgentConnectorToolPermission).
  'getAgentConnectorTools',
  // Per-agent action-kind permissions: getAgentPermissions(agentId) →
  // DesktopAgentPermission[]; setAgentPermission(agentId, action, mode).
  'getAgentPermissions',
  'setAgentPermission',
  // recordAgentApprovalAudit(agentId, action, decision): the desktop's audit line
  // for a Browser Use approval of a bot; refused over remote access.
  'recordAgentApprovalAudit',
  'getLeadPersona',
  'saveLeadPersona',
  'getLeadAgentBody',
  'saveLeadAgentBody',
  'getLeadStatus',
  // The one pixel face every Lead row on the bot page wears: `{ avatar }`
  // (null = the grey default), set from a mascot look or null.
  'getLeadAppearance',
  'setLeadAppearance',
  // The one bot order (agent ids; Mixy stays first and is not in it), shared by
  // the Bots page and the Sessions bot section on every device: `{ order }`.
  'getBotOrder',
  'setBotOrder',
  'setLeadCreated',
  'saveLeadIdentity',
  'saveAgentDefinition',
  'deleteAgentDefinition',
  // A deleted (archived) bot back as it was, its routines with it.
  'restoreAgentDefinition',
  'resetAgentDefinition',
  // Orchestration-mode and output-style instruction texts: save / reset to default.
  'saveInstructionFile',
  'resetInstructionFile',
  'saveHarnessMeta',
  'resetHarnessCategory',
  'saveModelRule',
  'deleteModelRule',
  'saveSystemRule',
  'deleteSystemRule',
  'saveProjectInstruction',
  'deleteProjectInstruction',
  'listProviders',
  'listProviderModels',
  'getProviderSetup',
  'getProviderAccounts',
  'updateProviderAccounts',
  'getUsageDashboard',
  'getUsageStats',
  'getUsageRequests',
  'getQuotaHistory',
  // getSharedStats({ period? }): taking part in the shared statistics; with a period also their figures.
  'getSharedStats',
  // getCreditedPeople(): `{ people? }`, the published sponsors and contributors.
  'getCreditedPeople',
  'setStatsSharing',
  'getSessionUsage',
  'consumeCodexRateLimitResetCredit',
  'getOnboardingStatus',
  'getOAuthProviderLoginStatus',
  'skipOnboarding',
  'completeOnboarding',
  'saveStarterGuideState',
  'loginOAuthProvider',
  'beginOAuthProviderLogin',
  'completeOAuthProviderLogin',
  'cancelOAuthProviderLogin',
  'saveProviderApiKey',
  'saveCustomProvider',
  'saveCustomProviderKey',
  'removeCustomProvider',
  'updateCustomProviderModel',
  'setModelPreferences',
  'testCustomProvider',
  'checkCustomProviderKeyEnv',
  'discoverCustomProviderModels',
  'saveOpenAIUsageSessionKey',
  'authenticateProvider',
  'forgetProviderAuth',
  'getChannelSetup',
  'setWebhookConfig',
  'saveSchedule',
  'deleteSchedule',
  'setScheduleEnabled',
  'runScheduleNow',
  'runWebhookNow',
  'retryRoutineDelivery',
  'testWebhook',
  'saveWebhook',
  'deleteWebhook',
  'setWebhookEnabled',
  // Media studio (image/video generation).
  'listMediaLanes',
  'listMediaAssets',
  'readMediaAsset',
  'cacheMediaThumbnail',
  'resolveMediaFile',
  'getMediaJob',
  'getMediaDefault',
  'setMediaDefault',
  'getMediaPins',
  'setMediaPin',
  'getMediaPrice',
  'getDreaminaConnector',
  'setDreaminaConnector',
  'startMediaJob',
  'cancelMediaJob',
  'deleteMediaAsset',
  'deleteMediaAssets',
  'listMediaBoards',
  'createMediaBoard',
  'renameMediaBoard',
  'deleteMediaBoard',
  'setMediaAssetBoard',
  'openMediaAsset',
  'openMediaFolder',
  // Network proxy (contract-network-proxy.ts).
  ...DESKTOP_NETWORK_PROXY_CAPABILITIES,
  // Lead worktrees (contract-worktree.ts).
  ...DESKTOP_WORKTREE_CAPABILITIES,
  // Import conversations from other apps (contract-import.ts).
  ...DESKTOP_IMPORT_CAPABILITIES,
  'clear',
] as const;

export type DesktopCapability = (typeof DESKTOP_CAPABILITIES)[number];

export const DESKTOP_READ_CAPABILITIES = [
  'isSetupRequestActive',
  'getLocalProviderModelDetails',
  'getAutoClear',
  'getUpdateSettings',
  'getUpdateStatus',
  'getProfile',
  'getCompactionSettings',
  'getRecapSettings',
  'getSessionTitleSettings',
  'getCacheWarmingSettings',
  'getHeartbeatSettings',
  'getReactionSettings',
  'getToolModuleSettings',
  'getDeveloperSettings',
  'getTidyEngineStatus',
  'getTidyInstallStatus',
  'getVoiceStatus',
  'toolsStatus',
  'getSystemShell',
  'mcpStatus',
  'getMcpServerConfig',
  'getMcpOAuthLoginStatus',
  'getDisabledSkills',
  'skillsStatus',
  'skillContent',
  'pluginsStatus',
  'contextStatus',
  'inheritancePreflight',
  'getSessionReviewDiff',
  'getSessionReviewFilePatch',
  'getTurnReviewDiff',
  'getTurnReviewFilePatch',
  'getTurnChanges',
  'previewUndo',
  'listPresets',
  'getWebSearchRoute',
  'listWebSearchModels',
  'listAgents',
  'listWorkflows',
  'getWorkflowPack',
  'getOrchestrationMode',
  'getConfiguredOrchestrationMode',
  'getAgentDefinition',
  'listInstructionFiles',
  'getInstructionFile',
  'getHarnessMeta',
  'previewHarness',
  'previewModelRuleMatches',
  'listHarnessTools',
  'archivedAgentIdentities',
  'getAgentAvatarImage',
  'getAgentConnectors',
  'getProjectConnectors',
  'getProjectUndoSnapshots',
  'getAgentAlwaysAllowedTools',
  'getAgentConnectorTools',
  'getAgentPermissions',
  'listConnectorTools',
  'getLeadPersona',
  'getLeadAgentBody',
  'getLeadStatus',
  'getLeadAppearance',
  'getBotOrder',
  'getOutputStyle',
  'listOutputStyles',
  'getTheme',
  'listProviders',
  'listProviderModels',
  'getProviderSetup',
  'getUsageDashboard',
  'getUsageStats',
  'getUsageRequests',
  'getQuotaHistory',
  'getSharedStats',
  'getCreditedPeople',
  'getSessionUsage',
  'getProviderAccounts',
  'getOnboardingStatus',
  'getOAuthProviderLoginStatus',
  'getChannelSetup',
  'listMediaLanes',
  'listMediaAssets',
  'listMediaBoards',
  'readMediaAsset',
  'resolveMediaFile',
  'getMediaJob',
  'getMediaDefault',
  'getMediaPins',
  'getMediaPrice',
  'getDreaminaConnector',
  ...DESKTOP_NETWORK_PROXY_READ_CAPABILITIES,
  ...DESKTOP_WORKTREE_READ_CAPABILITIES,
  ...DESKTOP_IMPORT_READ_CAPABILITIES,
] as const satisfies ReadonlyArray<DesktopCapability>;

export type DesktopReadCapability = (typeof DESKTOP_READ_CAPABILITIES)[number];

export interface DesktopCapabilityRequest {
  capability: DesktopCapability;
  args?: unknown[];
  /** The session the SURFACE that issued this command is painting. Focus
   *  decides nothing: a queue ×, /clear or /compact belongs to the session
   *  its own surface shows, not to whichever pane holds the caret. */
  sessionId?: string;
}

export interface DesktopCapabilityReadRequest {
  capability: DesktopReadCapability;
  args?: unknown[];
  sessionId?: string;
}

export type DesktopCapabilityReadResult = { ok: true; value: unknown } | { ok: false; error: string; code?: string };

/** One row of an agent's "권한" table (human-gate/store.mjs): an action kind
 *  and whether the agent asks, may (`allow`, "다시 묻지 않기") or is blocked.
 *  `rememberable: false` (payment, delete) never takes `allow`. */
export interface DesktopAgentPermission {
  action:
    | 'comment'
    | 'review'
    | 'message'
    | 'email'
    | 'publish'
    | 'form'
    | 'payment'
    | 'delete'
    | 'trash'
    | 'browser_submit'
    | 'browser_post'
    | 'browser_upload'
    /** A tool a hook's ask was allowed for every agent: `tool:<name>`. */
    | `tool:${string}`;
  mode: 'ask' | 'allow' | 'block';
  rememberable: boolean;
  /** The allow is every agent's ("Always allow"); turning it
   *  back to asking from any agent's table removes it for all. */
  shared?: boolean;
}

/** One recorded file of a turn's changes. */
export interface TurnChangesFile {
  /** Root-relative, forward slashes. */
  path: string;
  oldPath?: string;
  status: 'A' | 'M' | 'D' | 'R';
  additions: number;
  deletions: number;
  binary?: boolean;
  state: 'applied' | 'reverted';
  revertable: boolean;
  /** Why the file is not revertable. */
  reason?: string;
  /** Its replay/preview patch was dropped for size (byte-budget eviction or an oversized single turn). */
  patchOmitted?: true;
  /** The record kept no line counts for it (an old outside-root edit). */
  unmeasured?: true;
  /** Git ignores it (build output a file tool wrote): no turn preview. */
  ignored?: true;
}

/**
 * The reply of `getTurnChanges` (`[{ checkpointId, patch?, file? }]`),
 * `revertTurnChanges` and `reapplyTurnChanges`
 * (`[checkpointId, file | null, revision]`).
 */
export interface TurnChangesReply {
  /** pending = turn still finalizing; none = changed nothing; missing = no record (evicted/unknown). */
  status: 'ready' | 'pending' | 'none' | 'missing';
  checkpointId: string;
  revision: number;
  /** Absolute recorded root. */
  root: string;
  files: TurnChangesFile[];
  /** Only when `patch: true`; only that file's patch when `file` is given. */
  patch?: string;
  /** Some file applied and every applied file revertable. */
  canUndo: boolean;
  /** Some file reverted. */
  canReapply: boolean;
  /** Why canUndo is false when files exist. */
  reason?: string;
}

export interface DesktopProjectUndoSnapshotsUsage {
  projectPath: string;
  repositoryRoot: string | null;
  exists: boolean;
  bytes: number;
  busy: boolean;
  canClear: boolean;
}

export interface DesktopProjectUndoSnapshotsClearResult {
  cleared: boolean;
  freedBytes: number;
  remainingBytes: number;
}

export interface DesktopCapabilityResult<T = unknown> {
  value: T;
  snapshot: SessionSnapshot;
}
