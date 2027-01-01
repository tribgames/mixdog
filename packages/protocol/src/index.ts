// Generated from the Rust crates mixdog-protocol and mixdog-app-protocol
// (run `npm run protocol:codegen` from the repo root). Do not edit.

/**
 * Params of `account/authenticateProvider`.
 */
export type AccountAuthenticateProviderParams = { opId: OpId, threadId?: ThreadId, providerId: string, secret: string, };

/**
 * Params of `account/beginOAuthProviderLogin`.
 */
export type AccountBeginOAuthProviderLoginParams = { opId: OpId, threadId?: ThreadId, providerId: string, options?: JsonValue, };

/**
 * Params of `account/cancelOAuthProviderLogin`.
 */
export type AccountCancelOAuthProviderLoginParams = { opId: OpId, threadId?: ThreadId, flowId: LoginFlowId, };

/**
 * Params of `account/checkCustomProviderKeyEnv`.
 */
export type AccountCheckCustomProviderKeyEnvParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `account/completeOAuthProviderLogin`.
 */
export type AccountCompleteOAuthProviderLoginParams = { opId: OpId, threadId?: ThreadId, flowId: LoginFlowId, callbackUrl: string, };

/**
 * Params of `account/consumeCodexRateLimitResetCredit`.
 */
export type AccountConsumeCodexRateLimitResetCreditParams = { opId: OpId, threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `account/discoverCustomProviderModels`.
 */
export type AccountDiscoverCustomProviderModelsParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `account/forgetProviderAuth`.
 */
export type AccountForgetProviderAuthParams = { opId: OpId, threadId?: ThreadId, providerId: string, accountId?: string, };

/**
 * Params of `account/getOAuthProviderLoginStatus`.
 */
export type AccountGetOAuthProviderLoginStatusParams = { threadId?: ThreadId, flowId: LoginFlowId, };

/**
 * Params of `account/getQuotaHistory`.
 */
export type AccountGetQuotaHistoryParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `account/listWebSearchModels`.
 */
export type AccountListWebSearchModelsParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `account/loginOAuthProvider`.
 */
export type AccountLoginOAuthProviderParams = { opId: OpId, threadId?: ThreadId, providerId: string, };

/**
 * Params of `account/refreshProviderSetup`.
 */
export type AccountRefreshProviderSetupParams = { opId: OpId, force?: boolean, refresh?: boolean, unlockKeychain?: boolean, recheckKeychain?: boolean,
/**
 * A provider id whose current account's OAuth token is refreshed now unless it lasts
 * `minimumValidityMs` more (the host preflight of a benchmark run); needs `minimumValidityMs`.
 */
renewCredential?: string, minimumValidityMs?: number, };

/**
 * Params of `account/removeCustomProvider`.
 */
export type AccountRemoveCustomProviderParams = { opId: OpId, threadId?: ThreadId, providerId: string, };

/**
 * Params of `account/saveCustomProviderKey`.
 */
export type AccountSaveCustomProviderKeyParams = { opId: OpId, threadId?: ThreadId, providerId: string, secret: string, };

/**
 * Params of `account/saveCustomProvider`.
 */
export type AccountSaveCustomProviderParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `account/saveOpenAIUsageSessionKey`.
 */
export type AccountSaveOpenAIUsageSessionKeyParams = { opId: OpId, threadId?: ThreadId, secret: string, };

/**
 * Params of `account/saveProviderApiKey`.
 */
export type AccountSaveProviderApiKeyParams = { opId: OpId, threadId?: ThreadId, providerId: string, secret: string, options?: JsonValue, };

/**
 * Params of `account/testCustomProvider`.
 */
export type AccountTestCustomProviderParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `account/updateCustomProviderModel`.
 */
export type AccountUpdateCustomProviderModelParams = { opId: OpId, threadId?: ThreadId, providerId: string, modelId: string, patch: JsonValue, };

/**
 * Params of `account/updateProviderAccounts`.
 */
export type AccountUpdateProviderAccountsParams = { opId: OpId, threadId?: ThreadId, providerId: string, change: JsonValue, };

/**
 * What a registered unit of work is. The first five make a stop wait; the last three only
 * keep an unattended core alive.
 */
export type ActivityKind = "turn" | "approvalWait" | "subAgent" | "scheduledRun" | "backgroundShell" | "goal" | "schedule" | "channel";

/**
 * Params of `agent/agentDefinitionPresence`.
 */
export type AgentAgentDefinitionPresenceParams = { threadId?: ThreadId, agentIds: Array<string>, };

/**
 * Params of `agent/archivedAgentIdentities`.
 */
export type AgentArchivedAgentIdentitiesParams = { threadId?: ThreadId, agentIds: Array<string>, };

/**
 * Params of `agent/deleteAgentDefinition`.
 */
export type AgentDeleteAgentDefinitionParams = { opId: OpId, threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/getAgentAlwaysAllowedTools`.
 */
export type AgentGetAgentAlwaysAllowedToolsParams = { threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/getAgentAvatarImage`.
 */
export type AgentGetAgentAvatarImageParams = { threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/getAgentConnectorTools`.
 */
export type AgentGetAgentConnectorToolsParams = { threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/getAgentConnectors`.
 */
export type AgentGetAgentConnectorsParams = { threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/getAgentDefinition`.
 */
export type AgentGetAgentDefinitionParams = { threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/getAgentPermissions`.
 */
export type AgentGetAgentPermissionsParams = { threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/getLeadAgentBody`.
 */
export type AgentGetLeadAgentBodyParams = { threadId?: ThreadId, };

/**
 * Params of `agent/getLeadAppearance`.
 */
export type AgentGetLeadAppearanceParams = { threadId?: ThreadId, };

/**
 * Params of `agent/getLeadHomeRoute`.
 */
export type AgentGetLeadHomeRouteParams = { threadId?: ThreadId, };

/**
 * Params of `agent/getLeadPersona`.
 */
export type AgentGetLeadPersonaParams = { threadId?: ThreadId, };

/**
 * Params of `agent/getLeadStatus`.
 */
export type AgentGetLeadStatusParams = { threadId?: ThreadId, };

/**
 * Params of `agent/home/open`.
 */
export type AgentHomeOpenParams = { opId: OpId, agentId: string, };

/**
 * Params of `agent/home/reset`.
 */
export type AgentHomeResetParams = { opId: OpId, agentId: string, };

/**
 * Params of `agent/memory/delete`.
 */
export type AgentMemoryDeleteParams = { opId: OpId, agentId: string, entryId: string, indexRevision: JsonValue, };

/**
 * Params of `agent/memory/list`.
 */
export type AgentMemoryListParams = { agentId: string, };

/**
 * Params of `agent/pool/list`.
 */
export type AgentPoolListParams = Record<string, never>;

/**
 * Params of `agent/purgeAgentDefinition`.
 */
export type AgentPurgeAgentDefinitionParams = { opId: OpId, threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/recordAgentApprovalAudit`.
 */
export type AgentRecordAgentApprovalAuditParams = { opId: OpId, threadId?: ThreadId, agentId: string, action: string, decision: string, };

/**
 * Params of `agent/resetAgentDefinition`.
 */
export type AgentResetAgentDefinitionParams = { opId: OpId, threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/restoreAgentDefinition`.
 */
export type AgentRestoreAgentDefinitionParams = { opId: OpId, threadId?: ThreadId, agentId: string, };

/**
 * Params of `agent/saveAgentDefinition`.
 */
export type AgentSaveAgentDefinitionParams = { opId: OpId, threadId?: ThreadId, payload: JsonValue, options?: JsonValue, };

/**
 * Params of `agent/saveLeadAgentBody`.
 */
export type AgentSaveLeadAgentBodyParams = { opId: OpId, threadId?: ThreadId, text: string, };

/**
 * Params of `agent/saveLeadIdentity`.
 */
export type AgentSaveLeadIdentityParams = { opId: OpId, threadId?: ThreadId, payload: JsonValue, };

/**
 * Params of `agent/saveLeadPersona`.
 */
export type AgentSaveLeadPersonaParams = { opId: OpId, threadId?: ThreadId, text: string, };

/**
 * Params of `agent/setAgentConnectorEnabled`.
 */
export type AgentSetAgentConnectorEnabledParams = { opId: OpId, threadId?: ThreadId, agentId: string, connectorId: string, enabled: boolean, options?: JsonValue, };

/**
 * Params of `agent/setAgentConnectorToolPermission`.
 */
export type AgentSetAgentConnectorToolPermissionParams = { opId: OpId, threadId?: ThreadId, agentId: string, connectorId: string, toolName: string, permission: JsonValue, options?: JsonValue, };

/**
 * Params of `agent/setAgentConnectors`.
 */
export type AgentSetAgentConnectorsParams = { opId: OpId, threadId?: ThreadId, agentId: string, connectors: JsonValue, options?: JsonValue, };

/**
 * Params of `agent/setAgentPermission`.
 */
export type AgentSetAgentPermissionParams = { opId: OpId, threadId?: ThreadId, agentId: string, action: string, mode: string, options?: JsonValue, };

/**
 * Params of `agent/setLeadAppearance`.
 */
export type AgentSetLeadAppearanceParams = { opId: OpId, threadId?: ThreadId, avatar: JsonValue, };

/**
 * Params of `agent/setLeadCreated`.
 */
export type AgentSetLeadCreatedParams = { opId: OpId, threadId?: ThreadId, created: boolean, description?: string, };

/**
 * One category entry of an aggregate tool card header (`categories` / `doneCategories`).
 */
export type AggregateCategory = { key: string, category: string, active: string, done: string, noun: string, pluralNoun: string, effect: boolean, count: number, };

/**
 * `app/snapshot`: every unkeyed app section plus keyed sections bounded by
 * configuration (SPEC R14). Replaces the whole section store.
 */
export type AppSnapshotParams = { sections: Array<SectionUpdate>, };

export type AppSubscribeParams = { resumeFrom?: FeedPosition, };

export type AppSubscribeResponse = { subscription: Subscription, };

/**
 * Node accepts only `implicit`; anything else means none.
 */
export type ApprovalMode = "implicit";

/**
 * A phone notification's button on an approval (today's `answerApprovalNotification`).
 */
export type ApprovalNotificationAction = "allow" | "deny";

/**
 * What came of the button: `answered` (this answer resolved the approval), `settled` (it was answered already),
 * `open` (Allow is not taken from a notification for it: the phone opens the app instead).
 */
export type ApprovalNotificationOutcome = "answered" | "settled" | "open";

/**
 * Secret answer of a human-gate `provide-secret` request (today's `provideSecretInput`);
 * never part of a decision or a log record.
 */
export type ApprovalProvideSecretParams = { opId: OpId, requestId: RequestId, secret: string, };

export type ApprovalRemember = "once" | "session" | "agent" | "always";

/**
 * Durable outcome of a server request (P §8.4).
 */
export type ApprovalResolution = { "kind": "decided", decision: ToolApprovalDecision, device: string, connectionKind: ConnectionKind, at: number, } | { "kind": "timedOut", at: number, } | { "kind": "interrupted", at: number, } | { "kind": "cancelled", at: number, } | { "kind": "withdrawn", at: number, } | { "kind": "unavailable", at: number, };

export type AttachmentKind = "image" | "file" | "text";

/**
 * The picked file behind a resized image: its blob is kept while the record exists.
 */
export type AttachmentOriginal = { attachmentRef: string, mimeType: string, };

export type AutoEffortBase = "low" | "medium" | "high";

/**
 * Who judges a message's difficulty. The API key is never here, only whether one is stored.
 */
export type AutoEffortJudge = { kind: AutoEffortJudgeKind, source: AutoEffortJudgeSource,
/**
 * The connected model's route; `null` until one is chosen.
 */
route: JsonValue | null, address: string, model: string, keySaved: boolean,
/**
 * The last external judgment failed and its message ran at the base effort.
 */
failed: boolean,
/**
 * Set with `failed` where the cause is known and still stands.
 */
failedCode?: AutoEffortJudgeFailedCode, };

/**
 * Machine-readable reason why the external judge gives no judgment.
 */
export type AutoEffortJudgeFailedCode = "keyMissing";

export type AutoEffortJudgeKind = "local" | "external";

export type AutoEffortJudgeSource = "model" | "api";

export type AutoEffortModule = { supported: boolean, enabled: boolean,
/**
 * The judge model is on disk.
 */
installed: boolean,
/**
 * A download is in flight, including the boot download the settings did not start.
 */
installing: boolean, ready: boolean,
/**
 * Why the judge last failed to load; empty when it loaded or never failed.
 */
lastError: string, info: EffortJudgeInfo, };

/**
 * Server-produced and embedded in store records, which parse it strictly.
 */
export type BlobDescriptor = { digest: BlobDigest, bytes: number, mediaType: string, };

/**
 * Content digest `sha256:<64 lowercase hex>`.
 */
export type BlobDigest = string;

/**
 * One upload chunk; raw chunk ≤ `limits.maxBlobPutChunkBytes`. The blob is
 * complete when the bytes received hash to `digest`.
 */
export type BlobPutParams = { digest: BlobDigest, offset: number, bytesB64: string, };

export type BlobReadParams = { digest: BlobDigest, offset?: number,
/**
 * At most `limits.maxBlobPageBytes`.
 */
length?: number, };

export type BlobReadResponse = { bytesB64: string, };

/**
 * `{"blob":{"digest":"sha256:…","bytes":n,"mediaType":"…"}}`.
 */
export type BlobRef = { blob: BlobDescriptor, };

/**
 * The one bot order (Lead and Sessions bot lists): trimmed, de-duplicated agent ids, at most
 * 500. Mixy is pinned first by the UI and is not part of it. Empty means no stored order.
 * Result of `config/getBotOrder` and `config/setBotOrder`.
 */
export type BotOrder = { order: Array<string>, };

export type BrowserApprovalRequestParams = {
/**
 * Form submit / Enter, send/post click, upload, … (policy is the core's).
 */
action: string, request: JsonValue, threadId: ThreadId, turnId?: TurnId, itemId?: ItemId,
/**
 * Top-level chat that shows a sub-agent's request.
 */
surfaceThreadId?: ThreadId,
/**
 * Delegation chain from the surface thread to the asking thread.
 */
chain?: Array<ThreadId>, requestedAt: number, expiresAt?: number,
/**
 * Per-surface presentation order; the lowest is the active card (P §8.5).
 */
order: number, };

/**
 * A payload too large for the response, left in the host's blob store and read by digest.
 */
export type BrowserBlobRef = { digest: string, size: number, };

/**
 * Params of `browser/bridge/abort` (desktop -> core).
 */
export type BrowserBridgeAbortParams = { signalId: string, };

/**
 * Result of `browser/bridge/abort`.
 */
export type BrowserBridgeAbortResult = {
/**
 * How many running commands were stopped.
 */
cancelled: number, };

/**
 * Params of `browser/bridge/run` (desktop -> core): one command of the loopback browser bridge.
 */
export type BrowserBridgeRunParams = {
/**
 * The bridge's wire command: an object with `action`, the action's fields, `session_id` (`browser` when absent), `turn_id` and the runtime-set `unattended_run`, `unattended_agent`, `session_life` and `mail_link`.
 */
command: JsonValue,
/**
 * Names this call for `browser/bridge/abort`.
 */
signalId: string, };

/**
 * Result of `browser/bridge/run` and `browser/bridge/turn`: the bridge's own answer.
 */
export type BrowserBridgeRunResult = { ok: boolean, value?: BrowserBridgeValue,
/**
 * The redacted message of why the command failed.
 */
error?: string,
/**
 * The failed command's `BrowserCommandTiming`.
 */
timing?: JsonValue,
/**
 * The HTTP status the bridge answers when it is not 200: 400 (invalid request) or 429 (the allowance of concurrent commands is spent).
 */
status?: number, };

/**
 * Params of `browser/bridge/turn` (desktop -> core).
 */
export type BrowserBridgeTurnParams = { phase: BrowserBridgeTurnPhase,
/**
 * The session; `browser` when absent.
 */
sessionId?: string,
/**
 * The runtime's turn number: a positive safe integer.
 */
turnId: number,
/**
 * A turn that ended badly: its temporary pages are closed.
 */
aborted?: boolean, };

/**
 * Which end of a turn `browser/bridge/turn` marks.
 */
export type BrowserBridgeTurnPhase = "begin" | "finish";

/**
 * A bridge reply: what the browser command answered.
 */
export type BrowserBridgeValue = { text: string,
/**
 * The image of the reply (the same shape as a computer bridge reply's).
 */
image?: ComputerBridgeImage,
/**
 * `blocked` when the command ended inconclusively.
 */
outcome?: string,
/**
 * The command's `BrowserCommandTiming`: diagnostics, never model text.
 */
timing?: JsonValue, };

export type BrowserChildSession = { sessionId: string, frameId: string, url: string, };

export type BrowserClipRect = { x: number, y: number, width: number, height: number, };

export type BrowserClipRef = { snapshotId: string, ref: string, };

/**
 * Params of `browser/command`.
 */
export type BrowserCommandParams = { action: string, input?: JsonValue,
/**
 * The place of an `input` action in its sender's queue: `{v: 1, stream, run, seq}` (`RemoteWebrtcRelayInputOrder`). Once one of a
 * run fails, the rest of that run is refused.
 */
order?: JsonValue, };

export type BrowserCookiesOp = "get" | "set" | "delete" | "clear";

/**
 * The last dialog the host dismissed by itself.
 */
export type BrowserDismissedDialog = { type: string, message: string, at: number,
/**
 * Why nobody saw it: `unreachable` (its bridge request never reached the host) or `early` (it fired before the bridge was installed). Absent from an older host.
 */
reason?: string, };

export type BrowserDownloadsOp = "list" | "take";

/**
 * `capabilities.host.browserEngine`: this host serves the `host/browser/*` engine lane. `features` names optional parts of
 * version 1 the host implements; a host that omits the capability gets the `host/browser/command` forward path.
 */
export type BrowserEngineCapability = { version: number, features: Array<string>, };

/**
 * One CDP event of the allowlist (`BROWSER_ENGINE_EVENT_METHODS`), or a synthetic `Mixdog.*` one.
 */
export type BrowserEngineEvent = { sessionId?: string, method: string, params: JsonValue, t: number, };

/**
 * `test/browserEngine/run`: one tool call run through the engine. Registered only when mixdogd starts with MIXDOGD_TEST_HOOKS=1.
 */
export type BrowserEngineTestRunParams = { threadId: ThreadId, tool: BrowserTestTool, args: JsonValue, };

export type BrowserEngineTestRunResult = { text: string, image?: BrowserTestRunImage, isError: boolean, outcome?: JsonValue, };

export type BrowserEvalWorld = "main" | "utility";

export type BrowserExceptionDetails = { text: string, line?: number, column?: number, };

/**
 * The offset of a cross-origin frame in the top viewport.
 */
export type BrowserFrameOffset = { x: number, y: number, };

/**
 * The `browser/frame` push (Node's `browserRemoteFrame` event): its params are Node's payload itself, one frame of a session the
 * phone streams (`DesktopRemoteBrowserStreamFrame`: `frameId`, `sessionId`, `seq`, `documentId`, the page facts and, unless
 * withheld, `image` `{mimeType, data}` as base64), field for field and in the order Node's relay built it. At most one is
 * unacknowledged per subscription; the newest frame goes next, after the phone's `browser/streamAck` or 1.5 s.
 */
export type BrowserFrameParams = JsonValue;

export type BrowserHitGuard = { snapshotId: string, ref: string, };

export type BrowserImageFormat = "png" | "jpeg";

export type BrowserInitScript = { id: string, source: string, };

export type BrowserInputOutcome = "completed" | "dialog" | "cancelled" | "userInput" | "hitGuard";

export type BrowserInputTiming = { inputMs: number, keyEvents: number, mouseEvents: number, };

export type BrowserInsertTextStep = { text: string, };

export type BrowserInterceptOp = "add" | "remove" | "list" | "clear";

export type BrowserLeaseSpec = { commandId: string, ttlMs: number, };

export type BrowserListOp = "add" | "remove" | "list" | "clear";

export type BrowserMailLink = { url: string, expiresAt: number, };

export type BrowserMintedRef = { ref: string, role: string, name: string, };

export type BrowserNavigateKind = "url" | "reload" | "back" | "forward";

export type BrowserNavigateRefusal = { reason: string, };

export type BrowserOpenSpec = { url?: string, reveal: boolean, };

export type BrowserPageActor = "agent" | "person";

export type BrowserPageCloseReason = "agent" | "turnEnd" | "idle" | "discard";

export type BrowserPageReadKind = "text" | "documents" | "frames";

export type BrowserPageReadOptions = { maxChars?: number, frame?: FrameRef, selector?: string, includeHidden?: boolean,
/**
 * Where a text read starts, in UTF-16 units: a text longer than one read returns is read in parts.
 */
offset?: number,
/**
 * With a `selector`: the attributes of each match to bring back (at most 12; the host's own six when none is named).
 */
attributes?: Array<string>,
/**
 * With a `selector`: how many matches to take rows of (the count of all of them is still answered).
 */
limit?: number, };

/**
 * A JavaScript dialog the page is blocked on.
 */
export type BrowserPendingDialog = { type: string, message: string, defaultPrompt?: string, openedAt: number, sessionId?: string,
/**
 * The dialog belongs to the bridge's own page, not the person's.
 */
bridge: boolean, };

export type BrowserPendingFileChooser = { mode: string, openedAt: number, receiverKey: string, };

export type BrowserPerformanceOp = "start" | "stop" | "metrics";

/**
 * Where an `open`/`reveal` put the page (the old reply's "shown" / "pending" line).
 */
export type BrowserPlacement = "shown" | "pending";

export type BrowserPointerButton = "left" | "right" | "middle";

export type BrowserPointerKind = "move" | "click" | "dblclick" | "hover" | "down" | "up" | "wheel" | "tap" | "dragTo" | "swipe";

export type BrowserPointerStep = { kind: BrowserPointerKind, x: number, y: number, button?: BrowserPointerButton, modifiers?: Array<string>, deltaX?: number, deltaY?: number, toX?: number, toY?: number, hitGuard?: BrowserHitGuard, };

export type BrowserPressStep = { key: string, modifiers?: Array<string>, repeat?: number, };

export type BrowserRefusedRequest = { url: string, reason: string, };

/**
 * The region a screenshot is cut to: an element a snapshot ref names, or a rectangle in CSS pixels.
 */
export type BrowserScreenshotClip = BrowserClipRef | BrowserClipRect;

/**
 * The page's own size in image pixels and the scale its picture was delivered at.
 */
export type BrowserScreenshotScale = { width: number, height: number, scale: number, };

export type BrowserSignInOp = "beforeAction" | "afterCommand";

export type BrowserSnapshotElement = { ref: string, role: string, name: string, tag: string, href?: string, value?: string, sensitive?: boolean,
/**
 * A secret field that holds a value (never shown); an empty one has none.
 */
filled?: boolean, states?: Array<string>, inViewport?: boolean, depth?: number, matchField?: string, };

export type BrowserSnapshotMode = "full" | "interactive" | "query" | "viewport";

/**
 * The shape of `browser/accessibility.ts` `BrowserSnapshotPayload`, moved here as a schema type.
 */
export type BrowserSnapshotPayload = { snapshotId: string, url: string, title: string, scrollY: number, scrollHeight: number, viewportWidth: number, viewportHeight: number, elements: Array<BrowserSnapshotElement>, totalElements: number, scanned: number, scanCapped: boolean, crossOriginFrames: number, headings: Array<string>, text: string,
/**
 * The page holds more text than this excerpt carries.
 */
textClipped?: boolean, query: string,
/**
 * Interactive elements on the page before the query filter.
 */
unfilteredElements?: number, warnings?: Array<string>, };

export type BrowserStorageArea = "local" | "session";

export type BrowserStorageOp = "get" | "set" | "remove" | "clear";

/**
 * `browser/streamAck` (phone → core notification, Node's `browserRemoteStreamAck([sessionId, seq])`): the phone painted the
 * `browser/frame` of `seq`, so its next (newest) frame of the session may go out.
 */
export type BrowserStreamAckParams = { sessionId: string, seq: number, };

/**
 * Params of `browser/stream` (a phone's request, Node's `browserRemoteStream([sessionId, options])`): `on` starts or renews this
 * connection's subscription to the browser session with `request` (Node's `DesktopRemoteBrowserStreamOptions`
 * `{maxWidth, maxHeight, fit?}`, checked as `normalizeRemoteBrowserStreamOptions` checks it); `on: false` ends it (Node's `null`
 * options). A subscription lapses 4 s after its last renewal. On every change the core sends the host
 * `host/browser/viewFrames{on:true, request}` with the largest options of the session's subscribers, and `{on:false}` when the last
 * one ends; the phone's live-view signals name only a session it streams.
 */
export type BrowserStreamParams = { sessionId: string, on: boolean, request?: JsonValue, };

export type BrowserSurfaceOp = "reveal" | "hide" | "handoff";

export type BrowserTabSelector = { index?: number, pageId?: string, };

export type BrowserTestRunImage = { mimeType: string, data: string, };

export type BrowserTestTool = "browser" | "browser_devtools";

export type BrowserTurnOp = "begin" | "end" | "forget";

export type BrowserTypeStep = { text: string, delayMs?: number, };

export type BrowserUploadReceiver = { tag: string, accept?: string, multiple?: boolean, };

export type BrowserUploadRoute = "fileInput" | "chooser" | "drop" | "pickerClick";

export type BrowserUserInputReason = "pointer" | "key" | "dialog" | "takeover" | "filePicker";

/**
 * A phone's live-view signal (`browser/webrtcSignal` request, Node's `browserRemoteWebrtcSignal`
 * call) and the core's signal to that phone (the `browser/webrtcSignal` push, Node's
 * `browserRemoteWebrtc` event). `signal` is the validated wire object of
 * `mixdog-remote::webrtc::signal` (`ClientSignal` / `DesktopSignal`).
 */
export type BrowserWebrtcSignalParams = { signal: JsonValue, };

export type CapabilityState = { "state": "available" } | { "state": "unavailable", detail: string, };

/**
 * Channel-bridge tool call (today's channel `POST /call`).
 */
export type ChannelCallParams = {
/**
 * Today's `callId`.
 */
opId: OpId, name: string, args: JsonValue, };

/**
 * Params of `channel/deleteSchedule`.
 */
export type ChannelDeleteScheduleParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `channel/deleteWebhook`.
 */
export type ChannelDeleteWebhookParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `channel/getChannelSettings`.
 */
export type ChannelGetChannelSettingsParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `channel/getChannelSetup`.
 */
export type ChannelGetChannelSetupParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `channel/getChannelWorkerStatus`.
 */
export type ChannelGetChannelWorkerStatusParams = { threadId?: ThreadId, };

/**
 * Params of `channel/retryRoutineDelivery`.
 */
export type ChannelRetryRoutineDeliveryParams = { opId: OpId, threadId?: ThreadId, kind: string, name: string, };

/**
 * Params of `channel/runScheduleNow`.
 */
export type ChannelRunScheduleNowParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `channel/runWebhookNow`.
 */
export type ChannelRunWebhookNowParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `channel/saveSchedule`.
 */
export type ChannelSaveScheduleParams = { opId: OpId, threadId?: ThreadId, entry: JsonValue, options?: JsonValue, };

/**
 * Params of `channel/saveWebhook`.
 */
export type ChannelSaveWebhookParams = { opId: OpId, threadId?: ThreadId, entry: JsonValue, options?: JsonValue, };

/**
 * Params of `channel/setScheduleEnabled`.
 */
export type ChannelSetScheduleEnabledParams = { opId: OpId, threadId?: ThreadId, name: string, enabled: boolean, };

/**
 * Params of `channel/setWebhookConfig`.
 */
export type ChannelSetWebhookConfigParams = { opId: OpId, threadId?: ThreadId, patch: JsonValue, };

/**
 * Params of `channel/setWebhookEnabled`.
 */
export type ChannelSetWebhookEnabledParams = { opId: OpId, threadId?: ThreadId, name: string, enabled: boolean, };

/**
 * Params of `channel/testWebhook`.
 */
export type ChannelTestWebhookParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * `client/activity`: sent on user input, at most once per 60 s (client-side rate).
 */
export type ClientActivityParams = { at: number, };

/**
 * `client/draftRoute`: sent when a client's active New Task draft selects or releases ACP providers.
 */
export type ClientDraftRouteParams = { providers: Array<string>, };

export type ClientInfo = { name: string, title?: string,
/**
 * Must equal the core's `serverVersion` (version gate, no ranges).
 */
version: string, kind: ConnectionKind, build?: string, };

/**
 * Client notifications (X11): they take no in-flight slot.
 */
export type ClientNotification = { "method": "initialized" } | { "method": "terminal/input", "params": TerminalInputParams } | { "method": "terminal/resize", "params": TerminalResizeParams } | { "method": "process/input", "params": ProcessInputParams } | { "method": "client/activity", "params": ClientActivityParams } | { "method": "client/draftRoute", "params": ClientDraftRouteParams } | { "method": "client/perfLog", "params": ClientPerfLogParams } | { "method": "host/power", "params": HostPowerParams } | { "method": "host/update/report", "params": HostUpdateReportParams } | { "method": "host/browser/surface", "params": HostBrowserSurfaceParams } | { "method": "host/screen/displaysChanged", "params": ScreenDisplaysParams } | { "method": "host/screen/indicator/stop", "params": ScreenIndicatorStopParams } | { "method": "host/browser/page", "params": HostBrowserPageParams } | { "method": "host/browser/frame", "params": HostBrowserFrameParams } | { "method": "host/browser/events", "params": HostBrowserEventsParams } | { "method": "host/browser/page/facts", "params": HostBrowserPageFactsParams } | { "method": "host/browser/userInput", "params": HostBrowserUserInputParams } | { "method": "browser/streamAck", "params": BrowserStreamAckParams } | { "method": "host/notification/clicked", "params": HostNotificationClickedParams } | { "method": "host/window/closed", "params": HostWindowClosedParams } | { "method": "computer/pointerReleased", "params": ComputerPointerReleasedParams } | { "method": "host/computer/scopeReport", "params": HostComputerScopeReportParams } | { "method": "model/proxy/event", "params": ModelProxyEventParams } | { "method": "model/proxy/heartbeat", "params": ModelProxyHeartbeatParams } | { "method": "modelProxy/cancel", "params": ModelProxyRunCancelParams } | { "method": "ui/newTab/created", "params": UiNewTabCreatedParams } | { "method": "ui/screenSessions/changed", "params": UiScreenSessionsChangedParams } | { "method": "remote/connectionTimeline", "params": RemoteConnectionTimelineParams } | { "method": "setup/declined", "params": SetupDeclinedParams } | { "method": "voice/transcription/cancel", "params": VoiceTranscriptionCancelParams };

export type ClientPerfLogParams = { line: string, };

/**
 * Request from a client to the core.
 */
export type ClientRequest = { "method": "initialize", id: RequestId, params: InitializeParams, } | { "method": "app/subscribe", id: RequestId, params: AppSubscribeParams, } | { "method": "feed/subscribe", id: RequestId, params: FeedSubscribeParams, } | { "method": "feed/unsubscribe", id: RequestId, params: FeedUnsubscribeParams, } | { "method": "feed/heads", id: RequestId, params: FeedHeadsParams, } | { "method": "op/status", id: RequestId, params: OpStatusParams, } | { "method": "blob/read", id: RequestId, params: BlobReadParams, } | { "method": "blob/put", id: RequestId, params: BlobPutParams, } | { "method": "model/list", id: RequestId, params: ModelListParams, } | { "method": "feedback/upload", id: RequestId, params: FeedbackUploadParams, } | { "method": "approval/provideSecret", id: RequestId, params: ApprovalProvideSecretParams, } | { "method": "shell/prompt/answer", id: RequestId, params: ShellPromptAnswerParams, } | { "method": "shell/prompt/provideSecret", id: RequestId, params: ShellPromptProvideSecretParams, } | { "method": "shell/prompt/act", id: RequestId, params: ShellPromptActParams, } | { "method": "channel/call", id: RequestId, params: ChannelCallParams, } | { "method": "route/set", id: RequestId, params: RouteSetParams, } | { "method": "fast/set", id: RequestId, params: FastSetParams, } | { "method": "thread/start", id: RequestId, params: ThreadStartParams, } | { "method": "thread/resume", id: RequestId, params: ThreadResumeParams, } | { "method": "thread/unsubscribe", id: RequestId, params: ThreadIdParams, } | { "method": "thread/list", id: RequestId, params: ThreadListParams, } | { "method": "thread/read", id: RequestId, params: ThreadReadParams, } | { "method": "thread/turns/list", id: RequestId, params: ThreadTurnsListParams, } | { "method": "thread/items/list", id: RequestId, params: ThreadItemsListParams, } | { "method": "thread/items/read", id: RequestId, params: ThreadItemsReadParams, } | { "method": "thread/attachment/list", id: RequestId, params: ThreadPageParams, } | { "method": "thread/modelMessages/list", id: RequestId, params: ThreadModelMessagesListParams, } | { "method": "thread/finalAnswer/read", id: RequestId, params: ThreadFinalAnswerReadParams, } | { "method": "thread/readState/update", id: RequestId, params: ThreadReadStateUpdateParams, } | { "method": "thread/search", id: RequestId, params: ThreadSearchParams, } | { "method": "thread/name/set", id: RequestId, params: ThreadNameSetParams, } | { "method": "thread/metadata/update", id: RequestId, params: ThreadMetadataUpdateParams, } | { "method": "thread/archive", id: RequestId, params: ThreadOpParams, } | { "method": "thread/unarchive", id: RequestId, params: ThreadOpParams, } | { "method": "thread/delete", id: RequestId, params: ThreadDeleteParams, } | { "method": "thread/fork", id: RequestId, params: ThreadForkParams, } | { "method": "thread/continueInModel", id: RequestId, params: ThreadContinueInModelParams, } | { "method": "thread/window/set", id: RequestId, params: ThreadWindowSetParams, } | { "method": "thread/rewindTargets/list", id: RequestId, params: ThreadRewindTargetsListParams, } | { "method": "thread/rewind", id: RequestId, params: ThreadRewindParams, } | { "method": "thread/undo/preview", id: RequestId, params: ThreadUndoPreviewParams, } | { "method": "thread/undo", id: RequestId, params: ThreadUndoParams, } | { "method": "thread/undo/abandon", id: RequestId, params: ThreadUndoAbandonParams, } | { "method": "thread/repair", id: RequestId, params: ThreadRepairParams, } | { "method": "thread/clear", id: RequestId, params: ThreadClearParams, } | { "method": "thread/compact/start", id: RequestId, params: ThreadCompactStartParams, } | { "method": "thread/queue/delete", id: RequestId, params: ThreadQueueDeleteParams, } | { "method": "thread/approval/answerNotification", id: RequestId, params: ThreadApprovalAnswerNotificationParams, } | { "method": "thread/approval/answer", id: RequestId, params: ThreadApprovalAnswerParams, } | { "method": "thread/goal/set", id: RequestId, params: ThreadGoalSetParams, } | { "method": "thread/goal/clear", id: RequestId, params: ThreadOpParams, } | { "method": "thread/goal/control", id: RequestId, params: ThreadGoalControlParams, } | { "method": "thread/quotaResume/schedule", id: RequestId, params: ThreadOpParams, } | { "method": "thread/quotaResume/cancel", id: RequestId, params: ThreadOpParams, } | { "method": "thread/backgroundTerminals/terminate", id: RequestId, params: ThreadBackgroundTerminalParams, } | { "method": "thread/backgroundTerminals/release", id: RequestId, params: ThreadBackgroundTerminalParams, } | { "method": "thread/backgroundTerminals/clean", id: RequestId, params: ThreadOpParams, } | { "method": "thread/backgroundTerminals/output", id: RequestId, params: ThreadBackgroundTerminalOutputParams, } | { "method": "turn/start", id: RequestId, params: TurnStartParams, } | { "method": "turn/interrupt", id: RequestId, params: TurnInterruptParams, } | { "method": "turn/steer", id: RequestId, params: TurnSteerParams, } | { "method": "turn/takeover", id: RequestId, params: TurnTakeoverParams, } | { "method": "turn/retryFailed", id: RequestId, params: TurnRetryFailedParams, } | { "method": "thread/contextStatus", id: RequestId, params: ThreadContextStatusParams, } | { "method": "statusline/read", id: RequestId, params: StatuslineReadParams, } | { "method": "thread/getSessionUsage", id: RequestId, params: ThreadGetSessionUsageParams, } | { "method": "thread/getSessionWorktreeWork", id: RequestId, params: ThreadGetSessionWorktreeWorkParams, } | { "method": "thread/inheritancePreflight", id: RequestId, params: ThreadInheritancePreflightParams, } | { "method": "thread/listShellJobs", id: RequestId, params: ThreadListShellJobsParams, } | { "method": "thread/listStoppableShellJobs", id: RequestId, params: ThreadListStoppableShellJobsParams, } | { "method": "thread/getBranchMenu", id: RequestId, params: ThreadGetBranchMenuParams, } | { "method": "thread/askSide", id: RequestId, params: ThreadAskSideParams, } | { "method": "thread/cancelSide", id: RequestId, params: ThreadCancelSideParams, } | { "method": "thread/agentControl", id: RequestId, params: ThreadAgentControlParams, } | { "method": "thread/switchContext", id: RequestId, params: ThreadSwitchContextParams, } | { "method": "thread/setCwd", id: RequestId, params: ThreadSetCwdParams, } | { "method": "thread/setEffort", id: RequestId, params: ThreadSetEffortParams, } | { "method": "thread/setToolMode", id: RequestId, params: ThreadSetToolModeParams, } | { "method": "thread/setWorkflow", id: RequestId, params: ThreadSetWorkflowParams, } | { "method": "thread/setOrchestrationMode", id: RequestId, params: ThreadSetOrchestrationModeParams, } | { "method": "thread/setOutputStyle", id: RequestId, params: ThreadSetOutputStyleParams, } | { "method": "thread/revertTurnReview", id: RequestId, params: ThreadRevertTurnReviewParams, } | { "method": "thread/revertTurnReviewFile", id: RequestId, params: ThreadRevertTurnReviewFileParams, } | { "method": "thread/revertTurnChanges", id: RequestId, params: ThreadRevertTurnChangesParams, } | { "method": "thread/reapplyTurnChanges", id: RequestId, params: ThreadReapplyTurnChangesParams, } | { "method": "thread/clearSessionChangeHistory", id: RequestId, params: ThreadClearSessionChangeHistoryParams, } | { "method": "thread/stageAttachmentOriginal", id: RequestId, params: ThreadStageAttachmentOriginalParams, } | { "method": "thread/resizeImage", id: RequestId, params: ThreadResizeImageParams, } | { "method": "thread/imageRecovery", id: RequestId, params: ThreadImageRecoveryParams, } | { "method": "thread/pushNotice", id: RequestId, params: ThreadPushNoticeParams, } | { "method": "thread/setProgressHint", id: RequestId, params: ThreadSetProgressHintParams, } | { "method": "thread/rememberPromptHistory", id: RequestId, params: ThreadRememberPromptHistoryParams, } | { "method": "thread/restoreOlderTranscript", id: RequestId, params: ThreadRestoreTranscriptParams, } | { "method": "thread/restoreNewerTranscript", id: RequestId, params: ThreadRestoreTranscriptParams, } | { "method": "config/getSettingsSnapshot", id: RequestId, params: ConfigGetSettingsSnapshotParams, } | { "method": "thread/requestWorktree", id: RequestId, params: ThreadRequestWorktreeParams, } | { "method": "thread/mergeWorkspace", id: RequestId, params: ThreadMergeWorkspaceParams, } | { "method": "thread/selectBranch", id: RequestId, params: ThreadSelectBranchParams, } | { "method": "project/inspectProjectBranch", id: RequestId, params: ProjectInspectProjectBranchParams, } | { "method": "project/getProjectBranchMenu", id: RequestId, params: ProjectGetProjectBranchMenuParams, } | { "method": "project/getProjectConnectors", id: RequestId, params: ProjectGetProjectConnectorsParams, } | { "method": "project/getProjectUndoSnapshots", id: RequestId, params: ProjectGetProjectUndoSnapshotsParams, } | { "method": "project/listWorktrees", id: RequestId, params: ProjectListWorktreesParams, } | { "method": "project/previewWorktreeCleanup", id: RequestId, params: ProjectPreviewWorktreeCleanupParams, } | { "method": "project/selectProjectBranch", id: RequestId, params: ProjectSelectProjectBranchParams, } | { "method": "project/mergeProjectBranch", id: RequestId, params: ProjectMergeProjectBranchParams, } | { "method": "project/manageProjectBranch", id: RequestId, params: ProjectManageProjectBranchParams, } | { "method": "project/removeWorktree", id: RequestId, params: ProjectRemoveWorktreeParams, } | { "method": "project/pruneWorktrees", id: RequestId, params: ProjectPruneWorktreesParams, } | { "method": "project/deleteWorktree", id: RequestId, params: ProjectDeleteWorktreeParams, } | { "method": "project/restoreWorktree", id: RequestId, params: ProjectRestoreWorktreeParams, } | { "method": "project/keepWorktree", id: RequestId, params: ProjectKeepWorktreeParams, } | { "method": "project/setArchivedSessionWorktrees", id: RequestId, params: ProjectSetArchivedSessionWorktreesParams, } | { "method": "project/setProjectConnectorEnabled", id: RequestId, params: ProjectSetProjectConnectorEnabledParams, } | { "method": "project/clearProjectUndoSnapshots", id: RequestId, params: ProjectClearProjectUndoSnapshotsParams, } | { "method": "agent/agentDefinitionPresence", id: RequestId, params: AgentAgentDefinitionPresenceParams, } | { "method": "agent/archivedAgentIdentities", id: RequestId, params: AgentArchivedAgentIdentitiesParams, } | { "method": "agent/getAgentDefinition", id: RequestId, params: AgentGetAgentDefinitionParams, } | { "method": "agent/getAgentAvatarImage", id: RequestId, params: AgentGetAgentAvatarImageParams, } | { "method": "agent/getAgentConnectors", id: RequestId, params: AgentGetAgentConnectorsParams, } | { "method": "agent/getAgentAlwaysAllowedTools", id: RequestId, params: AgentGetAgentAlwaysAllowedToolsParams, } | { "method": "agent/getAgentConnectorTools", id: RequestId, params: AgentGetAgentConnectorToolsParams, } | { "method": "agent/getAgentPermissions", id: RequestId, params: AgentGetAgentPermissionsParams, } | { "method": "agent/getLeadPersona", id: RequestId, params: AgentGetLeadPersonaParams, } | { "method": "agent/getLeadAgentBody", id: RequestId, params: AgentGetLeadAgentBodyParams, } | { "method": "agent/getLeadStatus", id: RequestId, params: AgentGetLeadStatusParams, } | { "method": "agent/getLeadHomeRoute", id: RequestId, params: AgentGetLeadHomeRouteParams, } | { "method": "agent/getLeadAppearance", id: RequestId, params: AgentGetLeadAppearanceParams, } | { "method": "agent/saveAgentDefinition", id: RequestId, params: AgentSaveAgentDefinitionParams, } | { "method": "agent/deleteAgentDefinition", id: RequestId, params: AgentDeleteAgentDefinitionParams, } | { "method": "agent/restoreAgentDefinition", id: RequestId, params: AgentRestoreAgentDefinitionParams, } | { "method": "agent/resetAgentDefinition", id: RequestId, params: AgentResetAgentDefinitionParams, } | { "method": "agent/purgeAgentDefinition", id: RequestId, params: AgentPurgeAgentDefinitionParams, } | { "method": "agent/setAgentConnectors", id: RequestId, params: AgentSetAgentConnectorsParams, } | { "method": "agent/setAgentConnectorEnabled", id: RequestId, params: AgentSetAgentConnectorEnabledParams, } | { "method": "agent/setAgentConnectorToolPermission", id: RequestId, params: AgentSetAgentConnectorToolPermissionParams, } | { "method": "agent/setAgentPermission", id: RequestId, params: AgentSetAgentPermissionParams, } | { "method": "agent/recordAgentApprovalAudit", id: RequestId, params: AgentRecordAgentApprovalAuditParams, } | { "method": "agent/saveLeadPersona", id: RequestId, params: AgentSaveLeadPersonaParams, } | { "method": "agent/saveLeadAgentBody", id: RequestId, params: AgentSaveLeadAgentBodyParams, } | { "method": "agent/setLeadCreated", id: RequestId, params: AgentSetLeadCreatedParams, } | { "method": "agent/saveLeadIdentity", id: RequestId, params: AgentSaveLeadIdentityParams, } | { "method": "agent/setLeadAppearance", id: RequestId, params: AgentSetLeadAppearanceParams, } | { "method": "config/getBotOrder", id: RequestId, params: ConfigGetBotOrderParams, } | { "method": "config/setBotOrder", id: RequestId, params: ConfigSetBotOrderParams, } | { "method": "agent/home/open", id: RequestId, params: AgentHomeOpenParams, } | { "method": "agent/home/reset", id: RequestId, params: AgentHomeResetParams, } | { "method": "agent/memory/list", id: RequestId, params: AgentMemoryListParams, } | { "method": "agent/memory/delete", id: RequestId, params: AgentMemoryDeleteParams, } | { "method": "agent/pool/list", id: RequestId, params: AgentPoolListParams, } | { "method": "room/create", id: RequestId, params: RoomCreateParams, } | { "method": "room/update", id: RequestId, params: RoomUpdateParams, } | { "method": "room/continue", id: RequestId, params: RoomContinueParams, } | { "method": "room/leave", id: RequestId, params: RoomLeaveParams, } | { "method": "room/send", id: RequestId, params: RoomSendParams, } | { "method": "room/reset", id: RequestId, params: RoomResetParams, } | { "method": "room/remove", id: RequestId, params: RoomRemoveParams, } | { "method": "instructions/listInstructionFiles", id: RequestId, params: InstructionsListInstructionFilesParams, } | { "method": "instructions/getInstructionFile", id: RequestId, params: InstructionsGetInstructionFileParams, } | { "method": "instructions/saveInstructionFile", id: RequestId, params: InstructionsSaveInstructionFileParams, } | { "method": "instructions/resetInstructionFile", id: RequestId, params: InstructionsResetInstructionFileParams, } | { "method": "instructions/setInstructionFiles", id: RequestId, params: InstructionsSetInstructionFilesParams, } | { "method": "instructions/getHarnessMeta", id: RequestId, params: InstructionsGetHarnessMetaParams, } | { "method": "instructions/saveHarnessMeta", id: RequestId, params: InstructionsSaveHarnessMetaParams, } | { "method": "instructions/resetHarnessCategory", id: RequestId, params: InstructionsResetHarnessCategoryParams, } | { "method": "instructions/saveModelRule", id: RequestId, params: InstructionsSaveModelRuleParams, } | { "method": "instructions/deleteModelRule", id: RequestId, params: InstructionsDeleteModelRuleParams, } | { "method": "instructions/saveSystemRule", id: RequestId, params: InstructionsSaveSystemRuleParams, } | { "method": "instructions/deleteSystemRule", id: RequestId, params: InstructionsDeleteSystemRuleParams, } | { "method": "instructions/previewHarness", id: RequestId, params: InstructionsPreviewHarnessParams, } | { "method": "instructions/previewModelRuleMatches", id: RequestId, params: InstructionsPreviewModelRuleMatchesParams, } | { "method": "instructions/listHarnessTools", id: RequestId, params: InstructionsListHarnessToolsParams, } | { "method": "instructions/saveProjectInstruction", id: RequestId, params: InstructionsSaveProjectInstructionParams, } | { "method": "instructions/deleteProjectInstruction", id: RequestId, params: InstructionsDeleteProjectInstructionParams, } | { "method": "connector/listConnectorTools", id: RequestId, params: ConnectorListConnectorToolsParams, } | { "method": "connector/addConnectorAccount", id: RequestId, params: ConnectorAddConnectorAccountParams, } | { "method": "config/getAutoClear", id: RequestId, params: ConfigGetAutoClearParams, } | { "method": "config/getCacheWarmingSettings", id: RequestId, params: ConfigGetCacheWarmingSettingsParams, } | { "method": "config/getCompactionSettings", id: RequestId, params: ConfigGetCompactionSettingsParams, } | { "method": "config/getDeveloperSettings", id: RequestId, params: ConfigGetDeveloperSettingsParams, } | { "method": "config/getOutputStyle", id: RequestId, params: ConfigGetOutputStyleParams, } | { "method": "config/getOrchestrationMode", id: RequestId, params: ConfigGetOrchestrationModeParams, } | { "method": "config/getConfiguredOrchestrationMode", id: RequestId, params: ConfigGetConfiguredOrchestrationModeParams, } | { "method": "config/getProfile", id: RequestId, params: ConfigGetProfileParams, } | { "method": "config/getRecapSettings", id: RequestId, params: ConfigGetRecapSettingsParams, } | { "method": "config/getSessionTitleSettings", id: RequestId, params: ConfigGetSessionTitleSettingsParams, } | { "method": "config/getHeartbeatSettings", id: RequestId, params: ConfigGetHeartbeatSettingsParams, } | { "method": "config/getReactionSettings", id: RequestId, params: ConfigGetReactionSettingsParams, } | { "method": "config/getSystemShell", id: RequestId, params: ConfigGetSystemShellParams, } | { "method": "config/getTheme", id: RequestId, params: ConfigGetThemeParams, } | { "method": "config/getToolModuleSettings", id: RequestId, params: ConfigGetToolModuleSettingsParams, } | { "method": "config/getUpdateSettings", id: RequestId, params: ConfigGetUpdateSettingsParams, } | { "method": "config/getWorktreeSettings", id: RequestId, params: ConfigGetWorktreeSettingsParams, } | { "method": "config/listOutputStyles", id: RequestId, params: ConfigListOutputStylesParams, } | { "method": "config/getNetworkProxy", id: RequestId, params: ConfigGetNetworkProxyParams, } | { "method": "config/testNetworkProxy", id: RequestId, params: ConfigTestNetworkProxyParams, } | { "method": "config/getWorkflowPack", id: RequestId, params: ConfigGetWorkflowPackParams, } | { "method": "config/isSetupRequestActive", id: RequestId, params: ConfigIsSetupRequestActiveParams, } | { "method": "config/setAutoUpdate", id: RequestId, params: ConfigSetAutoUpdateParams, } | { "method": "config/setCacheWarmingEnabled", id: RequestId, params: ConfigSetCacheWarmingEnabledParams, } | { "method": "config/setRecapEnabled", id: RequestId, params: ConfigSetRecapEnabledParams, } | { "method": "config/setAiSessionTitles", id: RequestId, params: ConfigSetAiSessionTitlesParams, } | { "method": "config/setHeartbeatEnabled", id: RequestId, params: ConfigSetHeartbeatEnabledParams, } | { "method": "config/setReactionsEnabled", id: RequestId, params: ConfigSetReactionsEnabledParams, } | { "method": "config/setWebSearchEnabled", id: RequestId, params: ConfigSetWebSearchEnabledParams, } | { "method": "config/setMemoryToolsEnabled", id: RequestId, params: ConfigSetMemoryToolsEnabledParams, } | { "method": "config/setAutoClear", id: RequestId, params: ConfigSetAutoClearParams, } | { "method": "config/setCompactionSettings", id: RequestId, params: ConfigSetCompactionSettingsParams, } | { "method": "config/setDeveloperOption", id: RequestId, params: ConfigSetDeveloperOptionParams, } | { "method": "config/setProfile", id: RequestId, params: ConfigSetProfileParams, } | { "method": "config/setHeartbeatInterval", id: RequestId, params: ConfigSetHeartbeatIntervalParams, } | { "method": "config/setSystemShell", id: RequestId, params: ConfigSetSystemShellParams, } | { "method": "config/setTheme", id: RequestId, params: ConfigSetThemeParams, } | { "method": "config/setWebSearchRoute", id: RequestId, params: ConfigSetWebSearchRouteParams, } | { "method": "config/setAutoEffortBase", id: RequestId, params: ConfigSetAutoEffortBaseParams, } | { "method": "config/setAutoEffortJudge", id: RequestId, params: ConfigSetAutoEffortJudgeParams, } | { "method": "config/setBuiltinToolEnabled", id: RequestId, params: ConfigSetBuiltinToolEnabledParams, } | { "method": "config/installBuiltinFeature", id: RequestId, params: ConfigInstallBuiltinFeatureParams, } | { "method": "config/setWorktreeSettings", id: RequestId, params: ConfigSetWorktreeSettingsParams, } | { "method": "config/setNetworkProxy", id: RequestId, params: ConfigSetNetworkProxyParams, } | { "method": "config/saveWorkflowPack", id: RequestId, params: ConfigSaveWorkflowPackParams, } | { "method": "config/createWorkflow", id: RequestId, params: ConfigCreateWorkflowParams, } | { "method": "config/deleteWorkflow", id: RequestId, params: ConfigDeleteWorkflowParams, } | { "method": "config/setModelPreferences", id: RequestId, params: ConfigSetModelPreferencesParams, } | { "method": "config/skipOnboarding", id: RequestId, params: ConfigSkipOnboardingParams, } | { "method": "config/completeOnboarding", id: RequestId, params: ConfigCompleteOnboardingParams, } | { "method": "config/saveStarterGuideState", id: RequestId, params: ConfigSaveStarterGuideStateParams, } | { "method": "config/claimSetupRequest", id: RequestId, params: ConfigClaimSetupRequestParams, } | { "method": "config/completeSetupRequest", id: RequestId, params: ConfigCompleteSetupRequestParams, } | { "method": "config/setExtensionScope", id: RequestId, params: ConfigSetExtensionScopeParams, } | { "method": "config/read", id: RequestId, params: ConfigReadParams, } | { "method": "config/value/write", id: RequestId, params: ConfigValueWriteParams, } | { "method": "config/batchWrite", id: RequestId, params: ConfigBatchWriteParams, } | { "method": "channel/getChannelSettings", id: RequestId, params: ChannelGetChannelSettingsParams, } | { "method": "channel/getChannelSetup", id: RequestId, params: ChannelGetChannelSetupParams, } | { "method": "channel/getChannelWorkerStatus", id: RequestId, params: ChannelGetChannelWorkerStatusParams, } | { "method": "channel/setWebhookConfig", id: RequestId, params: ChannelSetWebhookConfigParams, } | { "method": "channel/saveSchedule", id: RequestId, params: ChannelSaveScheduleParams, } | { "method": "channel/deleteSchedule", id: RequestId, params: ChannelDeleteScheduleParams, } | { "method": "channel/setScheduleEnabled", id: RequestId, params: ChannelSetScheduleEnabledParams, } | { "method": "channel/runScheduleNow", id: RequestId, params: ChannelRunScheduleNowParams, } | { "method": "channel/runWebhookNow", id: RequestId, params: ChannelRunWebhookNowParams, } | { "method": "channel/retryRoutineDelivery", id: RequestId, params: ChannelRetryRoutineDeliveryParams, } | { "method": "channel/testWebhook", id: RequestId, params: ChannelTestWebhookParams, } | { "method": "channel/saveWebhook", id: RequestId, params: ChannelSaveWebhookParams, } | { "method": "channel/deleteWebhook", id: RequestId, params: ChannelDeleteWebhookParams, } | { "method": "channel/setWebhookEnabled", id: RequestId, params: ChannelSetWebhookEnabledParams, } | { "method": "import/getConversationImportJobs", id: RequestId, params: ImportGetConversationImportJobsParams, } | { "method": "import/listImportableConversations", id: RequestId, params: ImportListImportableConversationsParams, } | { "method": "import/startConversationImport", id: RequestId, params: ImportStartConversationImportParams, } | { "method": "import/cancelConversationImport", id: RequestId, params: ImportCancelConversationImportParams, } | { "method": "import/registerConversationImportFile", id: RequestId, params: ImportRegisterConversationImportFileParams, } | { "method": "media/getMediaDefault", id: RequestId, params: MediaGetMediaDefaultParams, } | { "method": "media/getMediaJob", id: RequestId, params: MediaGetMediaJobParams, } | { "method": "media/getMediaPins", id: RequestId, params: MediaGetMediaPinsParams, } | { "method": "media/listMediaAssets", id: RequestId, params: MediaListMediaAssetsParams, } | { "method": "media/listMediaBoards", id: RequestId, params: MediaListMediaBoardsParams, } | { "method": "media/listMediaLanes", id: RequestId, params: MediaListMediaLanesParams, } | { "method": "media/readMediaAsset", id: RequestId, params: MediaReadMediaAssetParams, } | { "method": "media/resolveMediaFile", id: RequestId, params: MediaResolveMediaFileParams, } | { "method": "media/startMediaJob", id: RequestId, params: MediaStartMediaJobParams, } | { "method": "media/cancelMediaJob", id: RequestId, params: MediaCancelMediaJobParams, } | { "method": "media/deleteMediaAsset", id: RequestId, params: MediaDeleteMediaAssetParams, } | { "method": "media/deleteMediaAssets", id: RequestId, params: MediaDeleteMediaAssetsParams, } | { "method": "media/createMediaBoard", id: RequestId, params: MediaCreateMediaBoardParams, } | { "method": "media/renameMediaBoard", id: RequestId, params: MediaRenameMediaBoardParams, } | { "method": "media/deleteMediaBoard", id: RequestId, params: MediaDeleteMediaBoardParams, } | { "method": "media/setMediaAssetBoard", id: RequestId, params: MediaSetMediaAssetBoardParams, } | { "method": "media/setMediaDefault", id: RequestId, params: MediaSetMediaDefaultParams, } | { "method": "media/setMediaPin", id: RequestId, params: MediaSetMediaPinParams, } | { "method": "media/cacheMediaThumbnail", id: RequestId, params: MediaCacheMediaThumbnailParams, } | { "method": "media/openMediaAsset", id: RequestId, params: MediaOpenMediaAssetParams, } | { "method": "media/openMediaFolder", id: RequestId, params: MediaOpenMediaFolderParams, } | { "method": "media/getMediaPrice", id: RequestId, params: MediaGetMediaPriceParams, } | { "method": "media/getDreaminaConnector", id: RequestId, params: MediaGetDreaminaConnectorParams, } | { "method": "media/setDreaminaConnector", id: RequestId, params: MediaSetDreaminaConnectorParams, } | { "method": "mcp/getMcpServerConfig", id: RequestId, params: McpGetMcpServerConfigParams, } | { "method": "mcp/getMcpOAuthLoginStatus", id: RequestId, params: McpGetMcpOAuthLoginStatusParams, } | { "method": "mcp/mcpStatus", id: RequestId, params: McpMcpStatusParams, } | { "method": "mcp/addMcpServer", id: RequestId, params: McpAddMcpServerParams, } | { "method": "mcp/saveMcpServer", id: RequestId, params: McpSaveMcpServerParams, } | { "method": "mcp/removeMcpServer", id: RequestId, params: McpRemoveMcpServerParams, } | { "method": "mcp/setMcpServerEnabled", id: RequestId, params: McpSetMcpServerEnabledParams, } | { "method": "mcp/reconnectMcp", id: RequestId, params: McpReconnectMcpParams, } | { "method": "mcp/beginMcpOAuthLogin", id: RequestId, params: McpBeginMcpOAuthLoginParams, } | { "method": "mcp/cancelMcpOAuthLogin", id: RequestId, params: McpCancelMcpOAuthLoginParams, } | { "method": "mcp/completeMcpOAuthLogin", id: RequestId, params: McpCompleteMcpOAuthLoginParams, } | { "method": "mcp/signOutMcpServer", id: RequestId, params: McpSignOutMcpServerParams, } | { "method": "mcp/probeMcpServerAuth", id: RequestId, params: McpProbeMcpServerAuthParams, } | { "method": "mcp/enablePluginMcp", id: RequestId, params: McpEnablePluginMcpParams, } | { "method": "account/getOAuthProviderLoginStatus", id: RequestId, params: AccountGetOAuthProviderLoginStatusParams, } | { "method": "account/listWebSearchModels", id: RequestId, params: AccountListWebSearchModelsParams, } | { "method": "account/getQuotaHistory", id: RequestId, params: AccountGetQuotaHistoryParams, } | { "method": "account/authenticateProvider", id: RequestId, params: AccountAuthenticateProviderParams, } | { "method": "account/beginOAuthProviderLogin", id: RequestId, params: AccountBeginOAuthProviderLoginParams, } | { "method": "account/completeOAuthProviderLogin", id: RequestId, params: AccountCompleteOAuthProviderLoginParams, } | { "method": "account/cancelOAuthProviderLogin", id: RequestId, params: AccountCancelOAuthProviderLoginParams, } | { "method": "account/loginOAuthProvider", id: RequestId, params: AccountLoginOAuthProviderParams, } | { "method": "account/forgetProviderAuth", id: RequestId, params: AccountForgetProviderAuthParams, } | { "method": "account/updateProviderAccounts", id: RequestId, params: AccountUpdateProviderAccountsParams, } | { "method": "account/saveProviderApiKey", id: RequestId, params: AccountSaveProviderApiKeyParams, } | { "method": "account/saveCustomProvider", id: RequestId, params: AccountSaveCustomProviderParams, } | { "method": "account/saveCustomProviderKey", id: RequestId, params: AccountSaveCustomProviderKeyParams, } | { "method": "account/removeCustomProvider", id: RequestId, params: AccountRemoveCustomProviderParams, } | { "method": "account/updateCustomProviderModel", id: RequestId, params: AccountUpdateCustomProviderModelParams, } | { "method": "account/testCustomProvider", id: RequestId, params: AccountTestCustomProviderParams, } | { "method": "account/checkCustomProviderKeyEnv", id: RequestId, params: AccountCheckCustomProviderKeyEnvParams, } | { "method": "account/discoverCustomProviderModels", id: RequestId, params: AccountDiscoverCustomProviderModelsParams, } | { "method": "account/saveOpenAIUsageSessionKey", id: RequestId, params: AccountSaveOpenAIUsageSessionKeyParams, } | { "method": "account/consumeCodexRateLimitResetCredit", id: RequestId, params: AccountConsumeCodexRateLimitResetCreditParams, } | { "method": "account/refreshProviderSetup", id: RequestId, params: AccountRefreshProviderSetupParams, } | { "method": "localProvider/searchLocalProviderModels", id: RequestId, params: LocalProviderSearchLocalProviderModelsParams, } | { "method": "localProvider/inspectHuggingFaceModel", id: RequestId, params: LocalProviderInspectHuggingFaceModelParams, } | { "method": "localProvider/getLocalProviderModelDetails", id: RequestId, params: LocalProviderGetLocalProviderModelDetailsParams, } | { "method": "localProvider/installLocalProviderModel", id: RequestId, params: LocalProviderInstallLocalProviderModelParams, } | { "method": "localProvider/startLocalProviderInstallation", id: RequestId, params: LocalProviderStartLocalProviderInstallationParams, } | { "method": "localProvider/cancelLocalProviderInstallation", id: RequestId, params: LocalProviderCancelLocalProviderInstallationParams, } | { "method": "localProvider/discardLocalProviderInstallation", id: RequestId, params: LocalProviderDiscardLocalProviderInstallationParams, } | { "method": "localProvider/setLocalProviderIdleTtl", id: RequestId, params: LocalProviderSetLocalProviderIdleTtlParams, } | { "method": "localProvider/setLocalProviderContext", id: RequestId, params: LocalProviderSetLocalProviderContextParams, } | { "method": "localProvider/registerHuggingFaceModel", id: RequestId, params: LocalProviderRegisterHuggingFaceModelParams, } | { "method": "localProvider/startLocalProviderModelMaintenance", id: RequestId, params: LocalProviderStartLocalProviderModelMaintenanceParams, } | { "method": "localProvider/deleteLocalProviderModel", id: RequestId, params: LocalProviderDeleteLocalProviderModelParams, } | { "method": "localProvider/checkLocalProviderRuntimeUpdate", id: RequestId, params: LocalProviderCheckLocalProviderRuntimeUpdateParams, } | { "method": "localProvider/installLocalProviderRuntimeUpdate", id: RequestId, params: LocalProviderInstallLocalProviderRuntimeUpdateParams, } | { "method": "localProvider/revertLocalProviderRuntime", id: RequestId, params: LocalProviderRevertLocalProviderRuntimeParams, } | { "method": "usage/getUsageDashboard", id: RequestId, params: UsageGetUsageDashboardParams, } | { "method": "usage/getUsageStats", id: RequestId, params: UsageGetUsageStatsParams, } | { "method": "usage/getUsageRequests", id: RequestId, params: UsageGetUsageRequestsParams, } | { "method": "update/getUpdateStatus", id: RequestId, params: UpdateGetUpdateStatusParams, } | { "method": "update/checkForUpdate", id: RequestId, params: UpdateCheckForUpdateParams, } | { "method": "update/runUpdateNow", id: RequestId, params: UpdateRunUpdateNowParams, } | { "method": "update/desktop/command", id: RequestId, params: UpdateDesktopCommandParams, } | { "method": "voice/getVoiceStatus", id: RequestId, params: VoiceGetVoiceStatusParams, } | { "method": "voice/toggleVoice", id: RequestId, params: VoiceToggleVoiceParams, } | { "method": "voice/setVoiceVocabulary", id: RequestId, params: VoiceSetVoiceVocabularyParams, } | { "method": "voice/transcribeAudio", id: RequestId, params: VoiceTranscribeAudioParams, } | { "method": "voice/prepareTranscription", id: RequestId, params: VoicePrepareTranscriptionParams, } | { "method": "tidy/getTidyEngineStatus", id: RequestId, params: TidyGetTidyEngineStatusParams, } | { "method": "tidy/getTidyInstallStatus", id: RequestId, params: TidyGetTidyInstallStatusParams, } | { "method": "storage/getStorageSummary", id: RequestId, params: StorageGetStorageSummaryParams, } | { "method": "storage/listStorageItems", id: RequestId, params: StorageListStorageItemsParams, } | { "method": "storage/previewStorageClean", id: RequestId, params: StoragePreviewStorageCleanParams, } | { "method": "storage/cleanStorage", id: RequestId, params: StorageCleanStorageParams, } | { "method": "storage/cancelStorageClean", id: RequestId, params: StorageCancelStorageCleanParams, } | { "method": "stats/getSharedStats", id: RequestId, params: StatsGetSharedStatsParams, } | { "method": "stats/getCreditedPeople", id: RequestId, params: StatsGetCreditedPeopleParams, } | { "method": "stats/lookIn", id: RequestId, params: StatsLookInParams, } | { "method": "stats/previewStatsReport", id: RequestId, params: StatsPreviewStatsReportParams, } | { "method": "stats/setStatsSharing", id: RequestId, params: StatsSetStatsSharingParams, } | { "method": "skills/skillsStatus", id: RequestId, params: SkillsSkillsStatusParams, } | { "method": "skills/skillContent", id: RequestId, params: SkillsSkillContentParams, } | { "method": "skills/getDisabledSkills", id: RequestId, params: SkillsGetDisabledSkillsParams, } | { "method": "skills/addSkill", id: RequestId, params: SkillsAddSkillParams, } | { "method": "skills/saveSkill", id: RequestId, params: SkillsSaveSkillParams, } | { "method": "skills/removeSkill", id: RequestId, params: SkillsRemoveSkillParams, } | { "method": "skills/reloadSkills", id: RequestId, params: SkillsReloadSkillsParams, } | { "method": "skills/setDisabledSkills", id: RequestId, params: SkillsSetDisabledSkillsParams, } | { "method": "skills/setSkillEnabled", id: RequestId, params: SkillsSetSkillEnabledParams, } | { "method": "plugins/pluginsStatus", id: RequestId, params: PluginsPluginsStatusParams, } | { "method": "plugins/addPlugin", id: RequestId, params: PluginsAddPluginParams, } | { "method": "plugins/updatePlugin", id: RequestId, params: PluginsUpdatePluginParams, } | { "method": "plugins/setPluginEnabled", id: RequestId, params: PluginsSetPluginEnabledParams, } | { "method": "plugins/removePlugin", id: RequestId, params: PluginsRemovePluginParams, } | { "method": "plugins/reloadPlugins", id: RequestId, params: PluginsReloadPluginsParams, } | { "method": "tools/toolsStatus", id: RequestId, params: ToolsToolsStatusParams, } | { "method": "memory/memoryControl", id: RequestId, params: MemoryMemoryControlParams, } | { "method": "memory/recall", id: RequestId, params: MemoryRecallParams, } | { "method": "diagnostics/runDoctor", id: RequestId, params: DiagnosticsRunDoctorParams, } | { "method": "diagnostics/repairDoctor", id: RequestId, params: DiagnosticsRepairDoctorParams, } | { "method": "project/list", id: RequestId, params: ProjectListParams, } | { "method": "project/read", id: RequestId, params: ProjectReadParams, } | { "method": "project/create", id: RequestId, params: ProjectCreateParams, } | { "method": "project/touch", id: RequestId, params: ProjectTouchParams, } | { "method": "project/update", id: RequestId, params: ProjectUpdateParams, } | { "method": "project/delete", id: RequestId, params: ProjectDeleteParams, } | { "method": "project/ensureDirectory", id: RequestId, params: ProjectEnsureDirectoryParams, } | { "method": "project/directory", id: RequestId, params: ProjectDirectoryParams, } | { "method": "project/recoveryDirectory", id: RequestId, params: ProjectRecoveryDirectoryParams, } | { "method": "project/taskWorkspace", id: RequestId, params: ProjectTaskWorkspaceParams, } | { "method": "project/codeGraph", id: RequestId, params: ProjectCodeGraphParams, } | { "method": "projectFs/listDir", id: RequestId, params: ProjectFsListDirParams, } | { "method": "projectFs/readText", id: RequestId, params: ProjectFsReadTextParams, } | { "method": "projectFs/writeText", id: RequestId, params: ProjectFsWriteTextParams, } | { "method": "projectFs/writeTextBatch", id: RequestId, params: ProjectFsWriteTextBatchParams, } | { "method": "projectFs/stat", id: RequestId, params: ProjectFsStatParams, } | { "method": "projectFs/create", id: RequestId, params: ProjectFsCreateParams, } | { "method": "projectFs/rename", id: RequestId, params: ProjectFsRenameParams, } | { "method": "projectFs/move", id: RequestId, params: ProjectFsMoveParams, } | { "method": "projectFs/copy", id: RequestId, params: ProjectFsCopyParams, } | { "method": "projectFs/trash", id: RequestId, params: ProjectFsTrashParams, } | { "method": "projectFs/entryPath", id: RequestId, params: ProjectFsEntryPathParams, } | { "method": "projectFs/readLocal", id: RequestId, params: ProjectFsReadLocalParams, } | { "method": "projectFs/statLocal", id: RequestId, params: ProjectFsStatLocalParams, } | { "method": "projectFs/browseDirs", id: RequestId, params: ProjectFsBrowseDirsParams, } | { "method": "projectFs/searchText", id: RequestId, params: ProjectFsSearchTextParams, } | { "method": "projectFs/replaceText", id: RequestId, params: ProjectFsReplaceTextParams, } | { "method": "projectFs/recovery", id: RequestId, params: ProjectFsRecoveryParams, } | { "method": "projectFs/backup/read", id: RequestId, params: ProjectFsBackupReadParams, } | { "method": "projectFs/backup/write", id: RequestId, params: ProjectFsBackupWriteParams, } | { "method": "projectFs/backup/delete", id: RequestId, params: ProjectFsBackupDeleteParams, } | { "method": "projectFs/workspaceFile/read", id: RequestId, params: ProjectFsWorkspaceFileReadParams, } | { "method": "projectFs/workspaceFile/write", id: RequestId, params: ProjectFsWorkspaceFileWriteParams, } | { "method": "projectFs/readEditorSettings", id: RequestId, params: ProjectFsReadEditorSettingsParams, } | { "method": "projectFs/captureSnapshot", id: RequestId, params: ProjectFsCaptureSnapshotParams, } | { "method": "projectFs/localPageUrl", id: RequestId, params: ProjectFsLocalPageUrlParams, } | { "method": "projectFs/localPage/virtual", id: RequestId, params: ProjectFsLocalPageVirtualParams, } | { "method": "projectFs/grant/describe", id: RequestId, params: ProjectFsGrantDescribeParams, } | { "method": "projectFs/grant/redeem", id: RequestId, params: ProjectFsGrantRedeemParams, } | { "method": "projectFs/localPage/revokeOwner", id: RequestId, params: ProjectFsLocalPageRevokeOwnerParams, } | { "method": "projectFs/localPage/origin", id: RequestId, params: ProjectFsLocalPageOriginParams, } | { "method": "projectFs/localPage/assetType", id: RequestId, params: ProjectFsLocalPageAssetTypeParams, } | { "method": "projectFs/previewFile", id: RequestId, params: ProjectFsPreviewFileParams, } | { "method": "projectFs/previewRange", id: RequestId, params: ProjectFsPreviewRangeParams, } | { "method": "fs/watch", id: RequestId, params: FsWatchParams, } | { "method": "fs/unwatch", id: RequestId, params: FsUnwatchParams, } | { "method": "search/start", id: RequestId, params: SearchStartParams, } | { "method": "search/update", id: RequestId, params: SearchUpdateParams, } | { "method": "search/stop", id: RequestId, params: SearchStopParams, } | { "method": "transfer/beginRead", id: RequestId, params: TransferBeginReadParams, } | { "method": "transfer/beginZip", id: RequestId, params: TransferBeginZipParams, } | { "method": "transfer/serverDownload/begin", id: RequestId, params: TransferServerDownloadBeginParams, } | { "method": "transfer/serverDownload/step", id: RequestId, params: TransferServerDownloadIdParams, } | { "method": "transfer/serverDownload/finish", id: RequestId, params: TransferServerDownloadIdParams, } | { "method": "transfer/serverDownload/abort", id: RequestId, params: TransferServerDownloadIdParams, } | { "method": "transfer/serverDownload/check", id: RequestId, params: TransferServerDownloadCheckParams, } | { "method": "transfer/readRange", id: RequestId, params: TransferReadRangeParams, } | { "method": "transfer/authorizeRead", id: RequestId, params: TransferAuthorizeReadParams, } | { "method": "transfer/redeemGrant", id: RequestId, params: TransferRedeemGrantParams, } | { "method": "transfer/finishRead", id: RequestId, params: TransferFinishReadParams, } | { "method": "transfer/endRead", id: RequestId, params: TransferEndReadParams, } | { "method": "transfer/beginWrite", id: RequestId, params: TransferBeginWriteParams, } | { "method": "transfer/writeChunk", id: RequestId, params: TransferWriteChunkParams, } | { "method": "transfer/commit", id: RequestId, params: TransferCommitParams, } | { "method": "transfer/abort", id: RequestId, params: TransferAbortParams, } | { "method": "transfer/trash/info", id: RequestId, params: TransferTrashInfoParams, } | { "method": "transfer/trash/entry", id: RequestId, params: TransferTrashEntryParams, } | { "method": "transfer/grant/mint", id: RequestId, params: TransferGrantMintParams, } | { "method": "lsp/subscribe", id: RequestId, params: LspSubscribeParams, } | { "method": "lsp/unsubscribe", id: RequestId, params: LspSubscribeParams, } | { "method": "lsp/document", id: RequestId, params: LspDocumentParams, } | { "method": "lsp/request", id: RequestId, params: LspRequestParams, } | { "method": "document/preview", id: RequestId, params: DocumentPreviewParams, } | { "method": "document/previewPages", id: RequestId, params: DocumentPreviewPagesParams, } | { "method": "document/libreOfficeStatus", id: RequestId, params: DocumentLibreOfficeStatusParams, } | { "method": "document/installLibreOffice", id: RequestId, params: DocumentInstallLibreOfficeParams, } | { "method": "git/status", id: RequestId, params: GitStatusParams, } | { "method": "git/branches", id: RequestId, params: GitBranchesParams, } | { "method": "git/log", id: RequestId, params: GitLogParams, } | { "method": "git/show", id: RequestId, params: GitShowParams, } | { "method": "git/showDiff", id: RequestId, params: GitShowDiffParams, } | { "method": "git/showFile", id: RequestId, params: GitShowFileParams, } | { "method": "git/diff", id: RequestId, params: GitDiffParams, } | { "method": "git/stashList", id: RequestId, params: GitStashListParams, } | { "method": "git/requestContext", id: RequestId, params: GitRequestContextParams, } | { "method": "git/cliStatus", id: RequestId, params: GitCliStatusParams, } | { "method": "git/globalConfig/read", id: RequestId, params: GitGlobalConfigReadParams, } | { "method": "git/watch", id: RequestId, params: GitWatchParams, } | { "method": "git/unwatch", id: RequestId, params: GitUnwatchParams, } | { "method": "git/stage", id: RequestId, params: GitStageParams, } | { "method": "git/unstage", id: RequestId, params: GitUnstageParams, } | { "method": "git/commit", id: RequestId, params: GitCommitParams, } | { "method": "git/commitPaths", id: RequestId, params: GitCommitPathsParams, } | { "method": "git/amend", id: RequestId, params: GitAmendParams, } | { "method": "git/undoLastCommit", id: RequestId, params: GitUndoLastCommitParams, } | { "method": "git/push", id: RequestId, params: GitPushParams, } | { "method": "git/pull", id: RequestId, params: GitPullParams, } | { "method": "git/fetch", id: RequestId, params: GitFetchParams, } | { "method": "git/sync", id: RequestId, params: GitSyncParams, } | { "method": "git/stash", id: RequestId, params: GitStashParams, } | { "method": "git/stashPop", id: RequestId, params: GitStashPopParams, } | { "method": "git/stashApply", id: RequestId, params: GitStashApplyParams, } | { "method": "git/stashDrop", id: RequestId, params: GitStashDropParams, } | { "method": "git/createTag", id: RequestId, params: GitCreateTagParams, } | { "method": "git/deleteTag", id: RequestId, params: GitDeleteTagParams, } | { "method": "git/deleteBranch", id: RequestId, params: GitDeleteBranchParams, } | { "method": "git/renameBranch", id: RequestId, params: GitRenameBranchParams, } | { "method": "git/resetToCommit", id: RequestId, params: GitResetToCommitParams, } | { "method": "git/revertCommit", id: RequestId, params: GitRevertCommitParams, } | { "method": "git/revertFile", id: RequestId, params: GitRevertFileParams, } | { "method": "git/cherryPickCommit", id: RequestId, params: GitCherryPickCommitParams, } | { "method": "git/applyPatch", id: RequestId, params: GitApplyPatchParams, } | { "method": "git/ignore", id: RequestId, params: GitIgnoreParams, } | { "method": "git/continue", id: RequestId, params: GitContinueParams, } | { "method": "git/abortOperation", id: RequestId, params: GitAbortOperationParams, } | { "method": "git/globalConfig/write", id: RequestId, params: GitGlobalConfigWriteParams, } | { "method": "git/cli/install", id: RequestId, params: GitCliInstallParams, } | { "method": "github/status", id: RequestId, params: GithubStatusParams, } | { "method": "github/account", id: RequestId, params: GithubAccountParams, } | { "method": "github/login/start", id: RequestId, params: GithubLoginStartParams, } | { "method": "github/login/status", id: RequestId, params: GithubLoginStatusParams, } | { "method": "github/login/openBrowser", id: RequestId, params: GithubLoginOpenBrowserParams, } | { "method": "github/login/cancel", id: RequestId, params: GithubLoginCancelParams, } | { "method": "github/logout", id: RequestId, params: GithubLogoutParams, } | { "method": "github/install", id: RequestId, params: GithubInstallParams, } | { "method": "github/request", id: RequestId, params: GithubRequestParams, } | { "method": "github/starStatus", id: RequestId, params: GithubStarStatusParams, } | { "method": "github/star", id: RequestId, params: GithubStarParams, } | { "method": "github/pr/list", id: RequestId, params: GithubPrListParams, } | { "method": "github/pr/view", id: RequestId, params: GithubPrViewParams, } | { "method": "github/pr/diff", id: RequestId, params: GithubPrDiffParams, } | { "method": "github/pr/defaultBranch", id: RequestId, params: GithubPrDefaultBranchParams, } | { "method": "github/pr/create", id: RequestId, params: GithubPrCreateParams, } | { "method": "github/pr/checkout", id: RequestId, params: GithubPrCheckoutParams, } | { "method": "github/pr/merge", id: RequestId, params: GithubPrMergeParams, } | { "method": "review/diff/get", id: RequestId, params: ReviewDiffGetParams, } | { "method": "process/spawn", id: RequestId, params: ProcessSpawnParams, } | { "method": "process/kill", id: RequestId, params: ProcessKillParams, } | { "method": "process/resizePty", id: RequestId, params: ProcessResizePtyParams, } | { "method": "process/writeStdin", id: RequestId, params: ProcessWriteStdinParams, } | { "method": "terminal/ensure", id: RequestId, params: TerminalEnsureParams, } | { "method": "terminal/attach", id: RequestId, params: TerminalAttachParams, } | { "method": "terminal/profiles", id: RequestId, params: TerminalProfilesParams, } | { "method": "terminal/focus", id: RequestId, params: TerminalFocusParams, } | { "method": "terminal/pause", id: RequestId, params: TerminalPauseParams, } | { "method": "terminal/resume", id: RequestId, params: TerminalResumeParams, } | { "method": "terminal/dispose", id: RequestId, params: TerminalDisposeParams, } | { "method": "system/ports/subscribe", id: RequestId, params: SystemPortsSubscribeParams, } | { "method": "system/ports/unsubscribe", id: RequestId, params: SystemPortsUnsubscribeParams, } | { "method": "connections/subscribe", id: RequestId, params: ConnectionsSubscribeParams, } | { "method": "connections/unsubscribe", id: RequestId, params: ConnectionsUnsubscribeParams, } | { "method": "connections/ssh/list", id: RequestId, params: ConnectionsNoParams, } | { "method": "connections/ssh/rename", id: RequestId, params: ConnectionsRenameParams, } | { "method": "connections/ssh/forget", id: RequestId, params: ConnectionsIdParams, } | { "method": "connections/ssh/open", id: RequestId, params: ConnectionsIdParams, } | { "method": "connections/ssh/configHosts", id: RequestId, params: ConnectionsNoParams, } | { "method": "connections/ssh/inspect", id: RequestId, params: SshInspectParams, } | { "method": "connections/ssh/connect", id: RequestId, params: SshConnectParams, } | { "method": "connections/ssh/cancel", id: RequestId, params: SshCancelParams, } | { "method": "connections/ssh/askpassReply", id: RequestId, params: SshAskpassReplyParams, } | { "method": "connections/ssh/cleanup", id: RequestId, params: SshCleanupParams, } | { "method": "connections/ssh/updateSettings", id: RequestId, params: SshUpdateSettingsParams, } | { "method": "connections/ssh/diagnosticsLog", id: RequestId, params: SshDiagnosticsRefParams, } | { "method": "connections/ssh/diagnosticsCopy", id: RequestId, params: SshDiagnosticsRefParams, } | { "method": "connections/ssh/serverLog", id: RequestId, params: SshDiagnosticsRefParams, } | { "method": "connections/ssh/serverLogins", id: RequestId, params: ConnectionsIdParams, } | { "method": "connections/ssh/serverLoginBegin", id: RequestId, params: SshServerLoginProviderParams, } | { "method": "connections/ssh/serverLoginStatus", id: RequestId, params: SshServerLoginFlowParams, } | { "method": "connections/ssh/serverLoginComplete", id: RequestId, params: SshServerLoginCompleteParams, } | { "method": "connections/ssh/serverLoginCancel", id: RequestId, params: SshServerLoginFlowParams, } | { "method": "connections/ssh/serverLoginSaveKey", id: RequestId, params: SshServerLoginSaveKeyParams, } | { "method": "connections/ssh/serverLoginLogout", id: RequestId, params: SshServerLoginProviderParams, } | { "method": "connections/ssh/serverLoginRemoveCustom", id: RequestId, params: SshServerLoginProviderParams, } | { "method": "connections/ssh/openEphemeral", id: RequestId, params: SshOpenEphemeralParams, } | { "method": "connections/link/get", id: RequestId, params: ConnectionIdParams, } | { "method": "connections/link/retry", id: RequestId, params: ConnectionIdParams, } | { "method": "connections/link/retryNow", id: RequestId, params: ConnectionIdParams, } | { "method": "connections/link/requestSignIn", id: RequestId, params: ConnectionIdParams, } | { "method": "connections/ports/list", id: RequestId, params: ConnectionIdParams, } | { "method": "connections/ports/forward", id: RequestId, params: PortsForwardParams, } | { "method": "connections/ports/stop", id: RequestId, params: PortsStopParams, } | { "method": "connections/ports/dismiss", id: RequestId, params: PortsDismissParams, } | { "method": "connections/restore/get", id: RequestId, params: ConnectionsNoParams, } | { "method": "connections/restore/set", id: RequestId, params: ConnectionsRestoreState, } | { "method": "connections/restore/progress", id: RequestId, params: ConnectionsNoParams, } | { "method": "connections/endpoint", id: RequestId, params: ConnectionIdParams, } | { "method": "remoteHosts/list", id: RequestId, params: ConnectionsNoParams, } | { "method": "remoteHosts/redeemCode", id: RequestId, params: RemoteHostRedeemParams, } | { "method": "remoteHosts/rename", id: RequestId, params: ConnectionsRenameParams, } | { "method": "remoteHosts/forget", id: RequestId, params: ConnectionsIdParams, } | { "method": "remoteHosts/touch", id: RequestId, params: ConnectionsIdParams, } | { "method": "remoteHosts/presence", id: RequestId, params: RemoteHostPresenceParams, } | { "method": "remoteAccess/setEnabled", id: RequestId, params: RemoteAccessSetEnabledParams, } | { "method": "remoteAccess/setName", id: RequestId, params: RemoteAccessSetNameParams, } | { "method": "remoteAccess/setClientAlias", id: RequestId, params: RemoteAccessSetClientAliasParams, } | { "method": "remoteAccess/rotate", id: RequestId, params: RemoteAccessRotateParams, } | { "method": "remoteAccess/resolveClaim", id: RequestId, params: RemoteAccessResolveClaimParams, } | { "method": "remoteAccess/pairCode", id: RequestId, params: RemoteAccessPairCodeParams, } | { "method": "remoteAccess/revokeClient", id: RequestId, params: RemoteAccessRevokeClientParams, } | { "method": "remoteAccess/settleOwedControllerKeys", id: RequestId, params: RemoteAccessSettleOwedControllerKeysParams, } | { "method": "remoteAccess/deliverScreenControllerKey", id: RequestId, params: RemoteAccessDeliverScreenControllerKeyParams, } | { "method": "remoteAccess/pushPublicKey", id: RequestId, params: RemoteAccessPushPublicKeyParams, } | { "method": "remoteAccess/registerPushSubscription", id: RequestId, params: RemoteAccessRegisterPushSubscriptionParams, } | { "method": "remoteAccess/removePushSubscription", id: RequestId, params: RemoteAccessRemovePushSubscriptionParams, } | { "method": "remoteAccess/registerNativePush", id: RequestId, params: RemoteAccessRegisterNativePushParams, } | { "method": "remoteAccess/removeNativePush", id: RequestId, params: RemoteAccessRemoveNativePushParams, } | { "method": "remoteAccess/activate", id: RequestId, params: RemoteAccessActivateParams, } | { "method": "remoteAccess/state", id: RequestId, params: RemoteAccessStateParams, } | { "method": "pcAccess/readiness", id: RequestId, params: PcAccessReadinessParams, } | { "method": "pcAccess/approve", id: RequestId, params: PcAccessApproveParams, } | { "method": "migrate/profile/status", id: RequestId, params: MigrateProfileStatusParams, } | { "method": "migrate/profile/adopt", id: RequestId, params: MigrateProfileAdoptParams, } | { "method": "desktop/link/resolve", id: RequestId, params: DesktopLinkResolveParams, } | { "method": "desktop/link/resolvePath", id: RequestId, params: DesktopLinkResolvePathParams, } | { "method": "desktop/attachment/resolve", id: RequestId, params: DesktopAttachmentParams, } | { "method": "desktop/attachment/stage", id: RequestId, params: DesktopAttachmentParams, } | { "method": "desktop/workflowConfig/read", id: RequestId, params: DesktopWorkflowConfigReadParams, } | { "method": "desktop/fonts/list", id: RequestId, params: DesktopFontsListParams, } | { "method": "desktop/localLink/open", id: RequestId, params: DesktopLocalLinkOpenParams, } | { "method": "desktop/attachment/write", id: RequestId, params: DesktopAttachmentWriteParams, } | { "method": "desktop/attachment/thumbnail", id: RequestId, params: DesktopAttachmentThumbnailParams, } | { "method": "desktop/launchVersion/record", id: RequestId, params: DesktopLaunchVersionRecordParams, } | { "method": "desktop/launchVersion/acknowledge", id: RequestId, params: DesktopLaunchVersionAcknowledgeParams, } | { "method": "desktop/modelBootstrap/read", id: RequestId, params: DesktopModelBootstrapReadParams, } | { "method": "desktop/nativeToolCache/gc", id: RequestId, params: DesktopNativeToolCacheGcParams, } | { "method": "desktop/userFile/write", id: RequestId, params: DesktopUserFileWriteParams, } | { "method": "desktop/computer/inputAccess/request", id: RequestId, params: DesktopComputerInputAccessRequestParams, } | { "method": "desktopPet/state/read", id: RequestId, params: DesktopPetStateReadParams, } | { "method": "desktopPet/state/write", id: RequestId, params: DesktopPetStateWriteParams, } | { "method": "desktopPet/placement/resolve", id: RequestId, params: DesktopPetPlacementResolveParams, } | { "method": "browser/command", id: RequestId, params: BrowserCommandParams, } | { "method": "visualize/command", id: RequestId, params: VisualizeCommandParams, } | { "method": "computer/userControl", id: RequestId, params: ComputerUserControlParams, } | { "method": "computer/bridge/run", id: RequestId, params: ComputerBridgeRunParams, } | { "method": "computer/bridge/abort", id: RequestId, params: ComputerBridgeAbortParams, } | { "method": "browser/bridge/run", id: RequestId, params: BrowserBridgeRunParams, } | { "method": "browser/bridge/turn", id: RequestId, params: BrowserBridgeTurnParams, } | { "method": "browser/bridge/abort", id: RequestId, params: BrowserBridgeAbortParams, } | { "method": "dev/computer/run", id: RequestId, params: DevComputerRunParams, } | { "method": "notify/test", id: RequestId, params: NotifyTestParams, } | { "method": "notify/state", id: RequestId, params: NotifyStateParams, } | { "method": "ui/settings/announce", id: RequestId, params: UiSettingsChangedParams, } | { "method": "ui/providerModels/announce", id: RequestId, params: UiProviderModelsChangedParams, } | { "method": "host/claim", id: RequestId, params: HostClaimParams, } | { "method": "host/state/set", id: RequestId, params: HostStateSetParams, } | { "method": "host/remoteTarget/set", id: RequestId, params: HostRemoteTargetSetParams, } | { "method": "host/humanOnly/begin", id: RequestId, params: HostHumanOnlyBeginParams, } | { "method": "host/humanOnly/end", id: RequestId, params: HostHumanOnlyEndParams, } | { "method": "takeover/ready", id: RequestId, params: TakeoverReadyParams, } | { "method": "takeover/state", id: RequestId, params: TakeoverStateParams, } | { "method": "test/browserEngine/run", id: RequestId, params: BrowserEngineTestRunParams, } | { "method": "browser/webrtcSignal", id: RequestId, params: BrowserWebrtcSignalParams, } | { "method": "browser/stream", id: RequestId, params: BrowserStreamParams, } | { "method": "browser/screenDisplays", id: RequestId, params: ScreenDisplaysParams, } | { "method": "modelProxy/run", id: RequestId, params: ModelProxyRunParams, };

/**
 * WebSocket close codes (P §4.5, X17).
 */
export type CloseCode = 1000 | 1001 | 1003 | 1007 | 1008 | 1009 | 4000 | 4001 | 4002;

/**
 * How a compaction ended (the `status` of its divider row).
 */
export type CompactionStatus = "compacted" | "failed" | "no_change";

export type ComputerApprovalRequestParams = { request: JsonValue, threadId: ThreadId, turnId?: TurnId, itemId?: ItemId,
/**
 * Top-level chat that shows a sub-agent's request.
 */
surfaceThreadId?: ThreadId,
/**
 * Delegation chain from the surface thread to the asking thread.
 */
chain?: Array<ThreadId>, requestedAt: number, expiresAt?: number,
/**
 * Per-surface presentation order; the lowest is the active card (P §8.5).
 */
order: number, };

/**
 * Which stack runs Computer Use: the Rust helper, or (Windows, until the owner signs off) the desktop's legacy host.
 */
export type ComputerBackendSection = "helper" | "desktopHost";

/**
 * Params of `computer/bridge/abort` (desktop -> core).
 */
export type ComputerBridgeAbortParams = { sessionKey: string,
/**
 * The call to end; absent: the whole session is aborted.
 */
signalId?: string, };

/**
 * Result of `computer/bridge/abort`.
 */
export type ComputerBridgeAbortResult = {
/**
 * False when a session abort's cleanup was not confirmed.
 */
ok: boolean,
/**
 * How many running or queued calls were cancelled.
 */
cancelled: number, };

/**
 * The image of a bridge reply.
 */
export type ComputerBridgeImage = {
/**
 * Base64.
 */
data: string,
/**
 * `image/png` or `image/jpeg`.
 */
mimeType: string, };

/**
 * Params of `computer/bridge/run` (desktop -> core): one command of the loopback computer bridge, for the session it names.
 */
export type ComputerBridgeRunParams = {
/**
 * The bridge's wire command (`ComputerCommand`): an object with `action` and the action's fields; `session_id`, `turn_id` and `runtime_id` ride in it.
 */
command: JsonValue,
/**
 * The session the command runs in (the bridge's `session_id`, `default` when it names none).
 */
sessionKey: string,
/**
 * Names this call for `computer/bridge/abort`.
 */
signalId: string, };

/**
 * Result of `computer/bridge/run`: the bridge's own answer.
 */
export type ComputerBridgeRunResult = { ok: boolean, value?: ComputerBridgeValue,
/**
 * The redacted message of why the command failed.
 */
error?: string,
/**
 * The HTTP status the bridge answers when it is not 200: 400 (invalid request) or 429 (the allowance of concurrent requests is spent).
 */
status?: number, };

/**
 * A bridge reply (`ComputerCommandResult`).
 */
export type ComputerBridgeValue = { text: string, image?: ComputerBridgeImage, };

/**
 * Whether the end-of-run cleanup (held keys and buttons released) is done.
 */
export type ComputerCleanupState = "ready" | "pending" | "failed";

/**
 * The foreground lane in `computer` (Node's `host/command-queue-foreground.ts`): one keyboard and pointer, which the
 * sessions' foreground requests take one at a time.
 */
export type ComputerLaneSection = {
/**
 * Requests waiting behind the one in the lane.
 */
queued: number,
/**
 * The phase of the request in the lane (Node's `ComputerUseActivityPhase`, such as `active_foreground`).
 */
phase: string, };

/**
 * Params of `computer/pointerReleased` (desktop -> core notification): the user moved the real pointer over an agent
 * arrow, so the core ends that session's pointer hold.
 */
export type ComputerPointerReleasedParams = { sessionThreadId: ThreadId, };

/**
 * How a hold of the user's on the desktop ends (`host/user-input-refusal.ts` `resume_mode`): `idle` once the user has
 * been idle for the idle-resume interval, `manual` when they press Resume.
 */
export type ComputerResumeMode = "idle" | "manual";

/**
 * Section value of `computer` (SPEC R40).
 */
export type ComputerSection = { active: boolean, observeOnly: boolean, controller: string | null,
/**
 * Every session with an open execution, oldest first (the overlay draws one activity per session,
 * `overlay/model.ts`); `active`, `observeOnly` and `sessionThreadId` describe the latest of them.
 */
sessions: Array<ComputerSessionSection>, sessionThreadId: ThreadId | null,
/**
 * The user's hold on the desktop, which the pill offers to resume or stop; `null` while the user holds none.
 */
userControl: ComputerUserControlSection | null,
/**
 * The foreground lane every session's foreground input takes in turn; `null` while it is free.
 */
lane: ComputerLaneSection | null, backend: ComputerBackendSection, cleanupState: ComputerCleanupState,
/**
 * Seconds of user idleness after which a hold ends by itself; 0 = only Resume ends it.
 */
idleResumeSeconds: number, };

/**
 * How a session's active command reaches the screen.
 */
export type ComputerSessionMode = "foreground" | "background";

/**
 * One session's open execution in `computer`.
 */
export type ComputerSessionSection = { sessionThreadId: ThreadId, observeOnly: boolean,
/**
 * Windows with an active command of this session (the overlay and the user-input report read them).
 */
windowIds: Array<string>,
/**
 * How the active command reaches the screen; `null` while none runs.
 */
mode: ComputerSessionMode | null,
/**
 * The active command's phase word; `null` while none runs.
 */
phase: string | null, };

/**
 * Why a `takeover` of the user's hold is raised (`computer/userControl`).
 */
export type ComputerTakeoverReason = "desktop_unavailable" | "display_changed";

/**
 * What the Computer Use pill asks of `computer/userControl`.
 */
export type ComputerUserControlAction = "resume" | "stop" | "pause" | "takeover" | "configureIdleResume";

/**
 * Params of `computer/userControl` (desktop → core): the pill's Resume or Stop of the user's hold on the desktop.
 */
export type ComputerUserControlParams = { action: ComputerUserControlAction,
/**
 * The session the pill acts for; absent: every session.
 */
sessionThreadId?: ThreadId,
/**
 * `takeover` only: why the hold is taken. Checked by `ComputerUserControlParams::validate` (computer_host.rs).
 */
reason?: ComputerTakeoverReason,
/**
 * `configureIdleResume` only, 0..=60.
 */
seconds?: number, };

/**
 * Result of `computer/userControl`: whether the user's hold changed.
 */
export type ComputerUserControlResult = { ok: boolean, };

/**
 * The user's hold on the desktop in `computer` (Node's coordinator `userControlActive` and `takeoverReason`,
 * `session/coordinator.ts`): while it is active, automation waits.
 */
export type ComputerUserControlSection = { active: boolean,
/**
 * Why the user holds the desktop (Node's `pauseForUser` reasons: `user_takeover`, `user_stop`, `user_input_active`,
 * `input_cleanup_unconfirmed`, `authorization_changed`; `user_pause`, `desktop_unavailable` and `display_changed` from
 * `computer/userControl` pause and takeover).
 */
reason: string, resumeMode: ComputerResumeMode, };

export type ConfigBatchWriteParams = { opId: OpId, edits: Array<ConfigEdit>, };

/**
 * Params of `config/claimSetupRequest`.
 */
export type ConfigClaimSetupRequestParams = { opId: OpId, threadId?: ThreadId, id: string, owner: string, };

/**
 * Params of `config/completeOnboarding`.
 */
export type ConfigCompleteOnboardingParams = { opId: OpId, threadId?: ThreadId, payload?: JsonValue, };

/**
 * Params of `config/completeSetupRequest`.
 */
export type ConfigCompleteSetupRequestParams = { opId: OpId, threadId?: ThreadId, id: string, owner: string, receipt: JsonValue, };

/**
 * Params of `config/createWorkflow`.
 */
export type ConfigCreateWorkflowParams = { opId: OpId, threadId?: ThreadId, payload: JsonValue, };

/**
 * Params of `config/deleteWorkflow`.
 */
export type ConfigDeleteWorkflowParams = { opId: OpId, threadId?: ThreadId, workflowId: string, };

export type ConfigEdit = { path: ConfigPath, value: JsonValue, mode?: ConfigWriteMode, };

/**
 * Params of `config/getAutoClear`.
 */
export type ConfigGetAutoClearParams = { threadId?: ThreadId, };

/**
 * Params of `config/getBotOrder`.
 */
export type ConfigGetBotOrderParams = { threadId?: ThreadId, };

/**
 * Params of `config/getCacheWarmingSettings`.
 */
export type ConfigGetCacheWarmingSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getCompactionSettings`.
 */
export type ConfigGetCompactionSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getConfiguredOrchestrationMode`.
 */
export type ConfigGetConfiguredOrchestrationModeParams = { threadId?: ThreadId, };

/**
 * Params of `config/getDeveloperSettings`.
 */
export type ConfigGetDeveloperSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getHeartbeatSettings`.
 */
export type ConfigGetHeartbeatSettingsParams = { threadId?: ThreadId,
/**
 * The bot whose check-ins are read; none for Mixy.
 */
agentId?: string, };

/**
 * Params of `config/getNetworkProxy`.
 */
export type ConfigGetNetworkProxyParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `config/getOrchestrationMode`.
 */
export type ConfigGetOrchestrationModeParams = { threadId?: ThreadId, };

/**
 * Params of `config/getOutputStyle`.
 */
export type ConfigGetOutputStyleParams = { threadId?: ThreadId, };

/**
 * Params of `config/getProfile`.
 */
export type ConfigGetProfileParams = { threadId?: ThreadId, };

/**
 * Params of `config/getReactionSettings`.
 */
export type ConfigGetReactionSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getRecapSettings`.
 */
export type ConfigGetRecapSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getSessionTitleSettings`.
 */
export type ConfigGetSessionTitleSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getSettingsSnapshot`: `options` is `{ heavy }` (default on: adds the MCP, plugin and skill status).
 */
export type ConfigGetSettingsSnapshotParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `config/getSystemShell`.
 */
export type ConfigGetSystemShellParams = { threadId?: ThreadId, };

/**
 * Params of `config/getTheme`.
 */
export type ConfigGetThemeParams = { threadId?: ThreadId, };

/**
 * Params of `config/getToolModuleSettings`.
 */
export type ConfigGetToolModuleSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getUpdateSettings`.
 */
export type ConfigGetUpdateSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/getWorkflowPack`.
 */
export type ConfigGetWorkflowPackParams = { threadId?: ThreadId, workflowId: string, };

/**
 * Params of `config/getWorktreeSettings`.
 */
export type ConfigGetWorktreeSettingsParams = { threadId?: ThreadId, };

/**
 * Params of `config/installBuiltinFeature`.
 */
export type ConfigInstallBuiltinFeatureParams = { opId: OpId, threadId?: ThreadId, name: string, options?: JsonValue, };

/**
 * Params of `config/isSetupRequestActive`.
 */
export type ConfigIsSetupRequestActiveParams = { threadId?: ThreadId, id: string, owner: string, };

/**
 * Params of `config/listOutputStyles`.
 */
export type ConfigListOutputStylesParams = { threadId?: ThreadId, };

export type ConfigPath = string;

export type ConfigReadParams = { keys?: Array<ConfigPath>, };

export type ConfigReadResponse = { config: JsonValue, };

/**
 * Params of `config/saveStarterGuideState`.
 */
export type ConfigSaveStarterGuideStateParams = { opId: OpId, threadId?: ThreadId, state: JsonValue, };

/**
 * Params of `config/saveWorkflowPack`.
 */
export type ConfigSaveWorkflowPackParams = { opId: OpId, threadId?: ThreadId, payload: JsonValue, };

/**
 * Params of `config/setAiSessionTitles`.
 */
export type ConfigSetAiSessionTitlesParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `config/setAutoClear`.
 */
export type ConfigSetAutoClearParams = { opId: OpId, threadId?: ThreadId, input?: JsonValue, };

/**
 * Params of `config/setAutoEffortBase`.
 */
export type ConfigSetAutoEffortBaseParams = { opId: OpId, threadId?: ThreadId, level: string, };

/**
 * Params of `config/setAutoEffortJudge`: the changed fields of the judge choice, and an API key to store.
 */
export type ConfigSetAutoEffortJudgeParams = { opId: OpId, threadId?: ThreadId, judge: JsonValue, secret?: string, };

/**
 * Params of `config/setAutoUpdate`.
 */
export type ConfigSetAutoUpdateParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `config/setBotOrder`. Node rejects more than 500 ids, or an id that is empty after
 * trimming or longer than 128, with `usage: setBotOrder(an array of agent ids)`; an empty
 * list clears the stored order.
 */
export type ConfigSetBotOrderParams = { opId: OpId, threadId?: ThreadId, order: Array<string>, };

/**
 * Params of `config/setBuiltinToolEnabled`.
 */
export type ConfigSetBuiltinToolEnabledParams = { opId: OpId, threadId?: ThreadId, name: string, enabled: boolean, };

/**
 * Params of `config/setCacheWarmingEnabled`.
 */
export type ConfigSetCacheWarmingEnabledParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `config/setCompactionSettings`.
 */
export type ConfigSetCompactionSettingsParams = { opId: OpId, threadId?: ThreadId, input?: JsonValue, };

/**
 * Params of `config/setDeveloperOption`.
 */
export type ConfigSetDeveloperOptionParams = { opId: OpId, threadId?: ThreadId, id: string, enabled: boolean, };

/**
 * Params of `config/setExtensionScope`.
 */
export type ConfigSetExtensionScopeParams = { opId: OpId, threadId?: ThreadId, kind: string, name: string, projects?: Array<string>, };

/**
 * Params of `config/setHeartbeatEnabled`.
 */
export type ConfigSetHeartbeatEnabledParams = { opId: OpId, threadId?: ThreadId, enabled: boolean,
/**
 * The bot whose check-ins change; none for Mixy.
 */
agentId?: string, };

/**
 * Params of `config/setHeartbeatInterval`.
 */
export type ConfigSetHeartbeatIntervalParams = { opId: OpId, threadId?: ThreadId, minutes: number,
/**
 * The bot whose check-ins change; none for Mixy.
 */
agentId?: string, };

/**
 * Params of `config/setMemoryToolsEnabled`.
 */
export type ConfigSetMemoryToolsEnabledParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `config/setModelPreferences`.
 */
export type ConfigSetModelPreferencesParams = { opId: OpId, threadId?: ThreadId, providerId: string, changes: JsonValue, };

/**
 * Params of `config/setNetworkProxy`.
 */
export type ConfigSetNetworkProxyParams = { opId: OpId, threadId?: ThreadId, patch: JsonValue, options?: JsonValue, };

/**
 * Params of `config/setProfile`.
 */
export type ConfigSetProfileParams = { opId: OpId, threadId?: ThreadId, input?: JsonValue, };

/**
 * Params of `config/setReactionsEnabled`.
 */
export type ConfigSetReactionsEnabledParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `config/setRecapEnabled`.
 */
export type ConfigSetRecapEnabledParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `config/setSystemShell`.
 */
export type ConfigSetSystemShellParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `config/setTheme`.
 */
export type ConfigSetThemeParams = { opId: OpId, threadId?: ThreadId, id: string, options?: JsonValue, };

/**
 * Params of `config/setWebSearchEnabled`.
 */
export type ConfigSetWebSearchEnabledParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `config/setWebSearchRoute`.
 */
export type ConfigSetWebSearchRouteParams = { opId: OpId, threadId?: ThreadId, next: JsonValue, };

/**
 * Params of `config/setWorktreeSettings`.
 */
export type ConfigSetWorktreeSettingsParams = { opId: OpId, threadId?: ThreadId, patch: JsonValue, };

/**
 * Params of `config/skipOnboarding`.
 */
export type ConfigSkipOnboardingParams = { opId: OpId, threadId?: ThreadId, };

/**
 * Params of `config/testNetworkProxy`.
 */
export type ConfigTestNetworkProxyParams = { threadId?: ThreadId, options?: JsonValue, };

export type ConfigValueWriteParams = { opId: OpId,
/**
 * The scope the writer announces once the write is saved (Node's `notifySettingsChanged(scope)` after
 * `updateSetting`, remote-methods.ts:1098): `ui/settings/changed` is published even when the write changed nothing,
 * before the `agent` change the write itself makes.
 */
announce?: SettingsScope, path: ConfigPath, value: JsonValue, mode?: ConfigWriteMode, };

/**
 * How a `config/value/write` edit applies.
 */
export type ConfigWriteMode = "replace" | "initializeIfMissing" | "mergePatch" | "mergePatchBots" | "setConversation";

/**
 * The stored value after the write (`initializeIfMissing` returns the kept value), and the `agent` and `desktop`
 * subtrees of the config that same locked update saved (what Node's `updateConfigAsync` returned to the desktop).
 */
export type ConfigWriteResponse = { revision: number, values: Array<JsonValue>, config: JsonValue, };

/**
 * `connections/endpoint`: where a server window's relay dials the tunnel.
 */
export type ConnectionEndpoint = { url: string, token: string, serverInstanceId: string, };

/**
 * A connection (`local` or a saved server's id): `link/get`, `link/retry`, `link/retryNow`, `link/requestSignIn`,
 * `ports/list`, `endpoint`.
 */
export type ConnectionIdParams = { connectionId: string, };

/**
 * What the core knows about this connection.
 */
export type ConnectionInfo = { origin: Origin,
/**
 * Host-stamped device name used on submits, aborts and decisions (today's `viewerDevice`).
 */
device: string,
/**
 * The id of the desktop window this connection is the socket of (`Mixdog-Window`); absent for any other connection.
 */
window?: string, };

export type ConnectionKind = "desktop" | "tui" | "cli" | "remoteDesktop" | "phone" | "channelBridge";

/**
 * What the window shows while the tunnel is up, recovering, lost or paused for sleep.
 */
export type ConnectionLinkState = { "status": "connected" } | { "status": "reconnecting", attempt: number,
/**
 * Epoch ms; `null` while an attempt is running.
 */
nextRetryAt: number | null, } | { "status": "lost", terminal: boolean, code: string, message: string, settingsRequired?: boolean, } | { "status": "paused" };

export type ConnectionLinkView = { connectionId: string, state: ConnectionLinkState,
/**
 * Last health round trip through the tunnel in ms; `null` before the first.
 */
rttMs: number | null,
/**
 * `false` when the server cannot run terminals; everything else still works.
 */
terminalsAvailable: boolean,
/**
 * Whose provider logins the server's models run on: `server` shows the "Server account" badge beside the model name.
 */
modelLogin: SshModelLogin, };

/**
 * What the core tells a server window once it is attached again.
 */
export type ConnectionNotice = { "kind": "reattached", finished: Array<string>, continued: Array<string>, interruptedModelCalls: number, } | { "kind": "outcome-unknown", sessionId: string, toolIds: Array<string>, } | { "kind": "model-sign-in", provider: string, };

/**
 * A saved server or a saved remote PC by its id (`ssh/forget`, `ssh/open`, `ssh/serverLogins`, `remoteHosts/forget`).
 */
export type ConnectionsIdParams = { id: string, };

/**
 * Params of a method that takes nothing.
 */
export type ConnectionsNoParams = Record<string, never>;

/**
 * `connections/notice`: to every subscriber of that connection.
 */
export type ConnectionsNoticeParams = { connectionId: string, notice: ConnectionNotice, };

/**
 * `connections/ssh/rename`, `remoteHosts/rename`.
 */
export type ConnectionsRenameParams = { id: string, name: string, };

/**
 * `connections/restore/get` result and `connections/restore/set` params: "Reopen server windows when the app starts".
 */
export type ConnectionsRestoreState = { enabled: boolean, };

/**
 * `connections/signIn`, to this PC's window: a server window needs the user's connect attempt (sign in again, or confirm a
 * changed host key).
 */
export type ConnectionsSignInParams = { id: string, name: string, target: string, };

/**
 * `connections/subscribe`: with `connectionId` only `link/<id>` and `ports/<id>` are delivered.
 */
export type ConnectionsSubscribeParams = { connectionId?: string, };

export type ConnectionsUnsubscribeParams = { subscriptionId: SubscriptionId, };

/**
 * Params of `connector/addConnectorAccount`.
 */
export type ConnectorAddConnectorAccountParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `connector/listConnectorTools`.
 */
export type ConnectorListConnectorToolsParams = { threadId?: ThreadId, connectorId: string, };

export type ConversationNotificationOverride = { target: NotificationTarget, setting: ConversationNotificationSetting, };

/**
 * An override in force; "inherit" is the absence of an entry.
 */
export type ConversationNotificationSetting = { "mode": "always" } | { "mode": "muted", until: number | null, };

/**
 * Notification `core/drain` (`lifecycle-remote.md` §5.1 step 2): the core is draining; sent to
 * every connected client with what is still running, and the token that authorizes an abort.
 */
export type CoreDrainParams = { drainId: string, running: Array<DrainRunning>, confirmToken: string, };

export type CoreState = { "state": "serving" } | { "state": "migrating", kind: string, done: number, total: number, } | { "state": "draining", reason: DrainReason, };

/**
 * The GitHub logins of the published list, in its order.
 */
export type CreditedNames = { sponsors: Array<string>, contributors: Array<string>, };

/**
 * Result of `stats/getCreditedPeople`.
 */
export type CreditedPeople = {
/**
 * Absent while the list was never read.
 */
people?: CreditedNames, };

/**
 * How this core start's one-time `desktop` defaults separation ended (Node's app-ready `separateDefaults`). A
 * failure never stops the core; the desktop records it in its own diagnostics log as `defaults-separation-failed`
 * with `{ message }`, and the next start tries again.
 */
export type DefaultsSeparation = { ok: boolean,
/**
 * The failure's `error.message`, as Node's catch received it; absent when `ok`.
 */
message?: string, };

/**
 * One completion a woken batch delivered, located in the row's joined text: the row's text is the entries' texts joined by a
 * newline, and `start`/`end` are the entry's own text as UTF-16 code unit offsets (`text.slice(start, end)` in JavaScript).
 */
export type DeliveredCompletion = {
/**
 * The execution the entry reports; absent for an entry that named none.
 */
executionId?: string,
/**
 * The job's surface (`agent`, `shell`, ...) as the queued entry recorded it.
 */
surface?: string,
/**
 * The job's final status as the queued entry recorded it.
 */
status?: string, start: number, end: number, };

/**
 * Feed a server notification travels on (P §6, DS §2.1).
 */
export type Delivery = "thread" | "app" | { "scoped": ScopedFeedKind } | "anyScoped" | "connection";

export type DeliveryState = "notSent" | "ambiguous" | "accepted";

/**
 * Params of `desktop/attachment/resolve` and `desktop/attachment/stage`: an attachment (content hash) of a session.
 * Resolve answers `{attachment: {id, name, mimeType, kind, size}, bytes, viewName, dataUrl}`; stage answers `{path, attachment}`.
 */
export type DesktopAttachmentParams = { sessionId: string, attachmentId: string, };

/**
 * Params of `desktop/attachment/thumbnail`: the attachment's content hash (anything else answers `dataUrl: null`).
 */
export type DesktopAttachmentThumbnailParams = { attachmentRef: string, };

/**
 * Params of `desktop/attachment/write`: a `data:` URL and the attachment's name (any text; its extension is checked against an allowlist).
 */
export type DesktopAttachmentWriteParams = { dataUrl: string, name?: string, };

/**
 * Params of `desktop/computer/inputAccess/request`: none.
 */
export type DesktopComputerInputAccessRequestParams = Record<string, never>;

/**
 * Params of `desktop/fonts/list`: none. Answers `{families: string[]}`.
 */
export type DesktopFontsListParams = Record<string, never>;

/**
 * Params of `desktop/launchVersion/acknowledge`: the record file and the version whose notice was shown.
 */
export type DesktopLaunchVersionAcknowledgeParams = { path: string, version: string, };

/**
 * Params of `desktop/launchVersion/record`: the record file, the launched version and the process arguments (`--updated` marks a relaunch after an update).
 */
export type DesktopLaunchVersionRecordParams = { path: string, version: string, argv: Array<string>, };

/**
 * Params of `desktop/link/resolve`: a conversation link's href and the session's folder. Answers `{path: string | null}`.
 */
export type DesktopLinkResolveParams = { href: string, cwd?: string, };

/**
 * Params of `desktop/link/resolvePath`: an already decoded path and the session's folder. Answers `{path: string | null}`.
 */
export type DesktopLinkResolvePathParams = { path: string, cwd?: string, };

/**
 * Params of `desktop/localLink/open`: the project folder (absolute), the link's href, and the path the user confirmed (an executable target).
 */
export type DesktopLocalLinkOpenParams = { projectPath: string, href: string, confirmedPath?: string, };

/**
 * Params of `desktop/modelBootstrap/read`: none.
 */
export type DesktopModelBootstrapReadParams = Record<string, never>;

/**
 * Params of `desktop/nativeToolCache/gc`: the kinds of native tool a bundled copy now serves (`graph`, `patch`, `spawn`, `supervisor`; others are ignored).
 */
export type DesktopNativeToolCacheGcParams = { bundledKinds: Array<string>, };

/**
 * Params of `desktopPet/placement/resolve`: one of the rules that place the pet window, by `op`. Every answer is a plain
 * document: `geometry` -> `{ window, sprite, coreWidth, pinInset }`; `pinned`, `clamp`, `clampFree`, `herePosition`, `positionOn` ->
 * a point; `hereAnchor` -> the anchor; `displayFor` -> the display's id, or null for no display.
 */
export type DesktopPetPlacementResolveParams = { "op": "geometry" } & PlacementScale | { "op": "pinned" } & PlacementPinned | { "op": "clamp" } & PlacementClamp | { "op": "clampFree" } & PlacementClampFree | { "op": "hereAnchor" } & PlacementHereAnchor | { "op": "herePosition" } & PlacementHerePosition | { "op": "displayFor" } & PlacementDisplayFor | { "op": "positionOn" } & PlacementPositionOn;

/**
 * The pet's per-device settings, as `desktop-pet.json` stores them.
 */
export type DesktopPetPrefs = { enabled: boolean, keepAbove: boolean, collapsed: boolean, autoAdvance: boolean, autoClose: boolean, pinned: boolean, pinnedHere: boolean, onScreen: boolean,
/**
 * One of 50, 60, ... 200.
 */
scale: number,
/**
 * Saved free-floating window positions by display id.
 */
positions: { [key in string]?: PetPoint }, hereAnchor: PetHereAnchor | null, };

/**
 * Params of `desktopPet/state/changed`: the stored settings.
 */
export type DesktopPetStateChangedParams = { prefs: DesktopPetPrefs, };

/**
 * Params of `desktopPet/state/read`: none.
 */
export type DesktopPetStateReadParams = Record<string, never>;

/**
 * Params of `desktopPet/state/write`: the settings document. Anything malformed in it is stored as the default for that field.
 */
export type DesktopPetStateWriteParams = { prefs: JsonValue, };

/**
 * Params of `desktop/userFile/write`: the file and exactly one of `text` (UTF-8) and `dataBase64`.
 */
export type DesktopUserFileWriteParams = { path: string, text?: string, dataBase64?: string, };

/**
 * Params of `desktop/workflowConfig/read`: the JSONC settings file. Answers `{config: object | null}`.
 */
export type DesktopWorkflowConfigReadParams = { path: string, };

/**
 * The failure of a `dev/computer/run` command.
 */
export type DevComputerRunError = { code: string, message: string, };

/**
 * Params of `dev/computer/run` (client -> core): one command through the harness, refused with -32601 unless the core
 * was started with `MIXDOGD_TEST_HOOKS=1`.
 */
export type DevComputerRunParams = { sessionThreadId: ThreadId, command: JsonValue,
/**
 * At most 120000.
 */
timeoutMs?: number, };

/**
 * Result of `dev/computer/run`.
 */
export type DevComputerRunResult = { ok: boolean, text?: string, imageBlob?: HostComputerBlob, error?: DevComputerRunError, helperPid?: number, };

/**
 * Params of `diagnostics/repairDoctor`: one `issue` id of a run's `issues`.
 */
export type DiagnosticsRepairDoctorParams = { opId: OpId, threadId?: ThreadId, issue: string, };

/**
 * Params of `diagnostics/runDoctor`.
 */
export type DiagnosticsRunDoctorParams = { opId: OpId, threadId?: ThreadId, options?: JsonValue, };

/**
 * `files` of `WORKTREE_DIRTY`: a path preview, or a count (carry `too-large`).
 */
export type DirtyFiles = number | Array<string>;

/**
 * Params of `document/installLibreOffice`.
 */
export type DocumentInstallLibreOfficeParams = { opId: OpId, };

/**
 * Params of `document/libreOfficeStatus`.
 */
export type DocumentLibreOfficeStatusParams = { refresh?: boolean, };

/**
 * Params of `document/previewPages`.
 */
export type DocumentPreviewPagesParams = { root: string, rel: string, options?: JsonValue, };

/**
 * Params of `document/preview`.
 */
export type DocumentPreviewParams = { root: string, rel: string, options?: JsonValue, };

/**
 * Structured detail of a coded domain failure, one variant per code that
 * carries details today (worktree, merge, room and schedule refusals). Fields
 * and their optionality are the union over every producer of that code.
 * Shared by core-api and the wire. The error's text is never here: it is the error's own
 * `message`, as Node's `error.message`.
 */
export type DomainErrorDetail = { "type": "worktreeBusyJobs", reason: string, outcome?: string, admission?: string, sessions?: Array<string>, entryId?: string, kept?: string, workers?: number, jobs?: number, shellJobs?: number, starting?: number, sessionId?: string, } | { "type": "worktreeDirty", reason?: string, operation?: string, count?: number, files?: DirtyFiles, paths?: Array<string>, maxFiles?: number, maxBytes?: number, head?: string, baseCommit?: string, recoveryRef?: string, restored?: boolean, cause?: string, restoreError?: string, entryId?: string, ignored?: Array<string>, } | { "type": "worktreeDirtyChoice", count: number, paths: Array<string>, } | { "type": "worktreeTargetMismatch", target?: string, current?: string, expected?: string, actual?: string, } | { "type": "worktreeUnmerged", commit?: string, entryId?: string, branch?: string, mergeTarget?: string, commits?: number, } | { "type": "worktreeProjectUnknown", projectPath?: string, reason?: string, } | { "type": "worktreeUnsupportedRepo", projectPath?: string, file?: string, line?: number, rel?: string, baseBranch?: string, branch?: string, } | { "type": "worktreePathUnsafe", entryId: string, path: string, reason?: string, links?: Array<string>, count?: number, } | { "type": "worktreeRevisionConflict", entryId?: string, remaining?: Array<RemovalRemnant>, branch?: string, txId?: string, expectedRevision?: number, revision?: number, } | { "type": "worktreeBranchOccupied", branch: string, path?: string,
/**
 * `session` or `external` (today's `kind`).
 */
kind?: string, sessionId?: string, } | { "type": "worktreeMissing", entryId?: string, worktreeId?: string, path?: string, } | { "type": "worktreeFileRecovery", entryId: string, path: string, recoveryRoot: string, } | { "type": "worktreeDefaultBranch", branch: string, } | { "type": "worktreeDiskInsufficient", requiredBytes: number, freeBytes?: number, path: string, reason?: string, } | { "type": "worktreeLargeRepoConfirm", estimateBytes: number, thresholdBytes: number, } | { "type": "worktreeProjectMismatch", projectPath: string, worktreeId?: string, worktreeProject?: string, repoCommonDir?: string, } | { "type": "worktreeRemovalIncomplete", entryId: string, path: string, retryable: boolean, remaining: Array<RemovalRemnant>, reason?: string, revision?: number, } | { "type": "mergeFailed", reason: string, source?: string, aborted?: boolean, } | { "type": "mergeTargetDirty", operation: string, files: Array<string>, count?: number, } | { "type": "roomMemberSwitchedOff", name: string, } | { "type": "scheduleNameTaken", name: string, } | { "type": "scheduleRenameRunning", name: string, } | { "type": "scheduleRenameReloadFailed", name: string, } | { "type": "scheduleCronInvalid", expression: string, reason?: ScheduleCronInvalidReason, } | { "type": "diskCritical", freeBytes: number, } | { "type": "mergeConflict", files: Array<string>, } | { "type": "turnReviewRefused", cause: TurnReviewErrorCode, path?: string, } | { "type": "undoIneligible", reason: UndoIneligibleCode, } | { "type": "undoError", reason: UndoErrorCode, };

/**
 * One tracked download (`browser/downloads.ts` `TrackedBrowserDownload`).
 */
export type DownloadItem = { id: string, file: string, path: string, url: string, mimeType: string, state: string, received: number, total: number, startedAt: number, completedAt?: number, };

/**
 * What a paired phone asks to download (`transfer/authorizeRead`).
 */
export type DownloadSource = { "kind": "file", rel: string, } | { "kind": "sessionFile", path: string, } | { "kind": "mediaAsset", assetId: string, } | { "kind": "link", itemId: string, href: string, } | { "kind": "attachment", attachmentId: string, } | { "kind": "folder", path: string, } | { "kind": "export", input: JsonValue, };

/**
 * Why the core is winding down (LR §5, SPEC R22). Shared by core-api and the wire.
 */
export type DrainReason = "update" | "quit" | "restart" | "noClients";

/**
 * One unit of running work, as listed to the user.
 */
export type DrainRunning = { threadId: string | null, turnId: string | null, kind: ActivityKind, title: string, };

/**
 * The auto-effort judge model card (`effortJudgeInfo`).
 */
export type EffortJudgeInfo = { model: string, quantization: string, engine: string, device: string, modelBytes: number, ready: boolean, };

/**
 * The embedding model behind the memory module (`getEmbeddingInfo`).
 */
export type EmbeddingInfo = { model: string, dtype: string | null, dimensions: number | null,
/**
 * Empty until the model is loaded.
 */
device: string, engine: string, supported: boolean, };

/**
 * Empty result `{}`.
 */
export type EmptyResult = Record<string, never>;

/**
 * The overrides of the `emulate` command (`browser/emulation-validation.ts`); the host merges them with the pane viewport.
 */
export type EmulationSpec = { width?: number, height?: number, deviceScaleFactor?: number, mobile?: boolean, touch?: boolean, userAgent?: string, locale?: string, timezone?: string, colorScheme?: string, reducedMotion?: boolean, networkProfile?: string, cpuThrottlingRate?: number, orientation?: string, latitude?: number, longitude?: number, accuracy?: number, headers?: { [key in string]?: string }, };

export type EnabledModule = { enabled: boolean, };

/**
 * `{"reason": …, …typed fields}`.
 */
export type ErrorData = { "reason": "notInitialized" } | { "reason": "alreadyInitialized" } | { "reason": "clientOutdated", serverVersion: string, clientVersion: string, } | { "reason": "serverOutdated", serverVersion: string, clientVersion: string, } | { "reason": "serverShuttingDown", drainReason: DrainReason, } | { "reason": "coreMigrating", kind: string, done: number, total: number, } | { "reason": "catalogRebuilding", done: number, total: number, } | { "reason": "threadNotFound", threadId: ThreadId, } | { "reason": "threadClosing", threadId: ThreadId, } | { "reason": "turnNotActive", threadId: ThreadId, turnId?: TurnId, } | { "reason": "itemNotFound", threadId: ThreadId, itemId: ItemId, } | { "reason": "queuedEntryNotFound", threadId: ThreadId, queuedId: QueuedId, } | { "reason": "preconditionFailed", expected: JsonValue, actual: JsonValue, } | { "reason": "permissionDenied", method: string, origin: Origin, } | { "reason": "capabilityUnavailable", capability: string, detail: string, } | { "reason": "opFenced", opId: OpId, } | { "reason": "connectionClosed" } | { "reason": "storeDamaged", threadId: ThreadId, fileNo: number, offset: number, } | { "reason": "blobNotFound", digest: BlobDigest, } | { "reason": "itemTooLarge", limit: number, } | { "reason": "domainError", domain: string, code?: string, message?: string, detail?: DomainErrorDetail, } | { "reason": "methodNotFound", method: string, } | { "reason": "invalidParams", path: string, expected: string, } | { "reason": "opIdConflict", opId: OpId, } | { "reason": "opIdExpired", opId: OpId, watermark: string, } | { "reason": "opIdRequired" } | { "reason": "cursorInvalidated", threadId: ThreadId, historyRev: number, } | { "reason": "inputTooLarge", limit: number, } | { "reason": "internal", incidentId: string, } | { "reason": "barrierFailed", scope: string, ioKind: string, } | { "reason": "storageIndeterminate", scope: string, } | { "reason": "storageUnsupported", op: string, osError: string, } | { "reason": "externalOutcomeUnknown", opId: OpId, effect: string, target: string, } | { "reason": "providerError", provider: string, status?: number, kind: string, } | { "reason": "cancelled", by: string, } | { "reason": "blobCorrupt", digest: BlobDigest, } | { "reason": "inflightLimit", class: RequestClass, limit: number, } | { "reason": "windowFull", threadId: ThreadId, } | { "reason": "queueFull", queue: string, } | { "reason": "invalidServerRequestResponse", requestId: RequestId, detail: string, };

/**
 * `error`: a connection-scoped failure, or a thread error with `willRetry`.
 */
export type ErrorNotificationParams = { error: JsonRpcErrorBody, threadId?: ThreadId, willRetry?: boolean, providerError?: ProviderErrorDetail, };

/**
 * Params of `fast/set`.
 */
export type FastSetParams = { opId: OpId, threadId?: ThreadId, on: boolean, };

/**
 * 128-bit random feed epoch, lowercase hex.
 */
export type FeedEpoch = string;

/**
 * The live subscriptions whose heads the client needs to check after waking.
 */
export type FeedHeadsParams = {
/**
 * If omitted, check every live subscription on this connection.
 */
feedIds?: Array<FeedId>, };

/**
 * A head for each requested subscription, in request order; null if not live on this connection.
 */
export type FeedHeadsResponse = {
/**
 * The corresponding feed ids when the request did not specify any.
 */
feedIds?: Array<FeedId>, positions: Array<FeedPosition | null>, };

/**
 * Feed id: `app`, a thread id, or a scoped feed `<kind>:<key>` (see `ScopedFeedKind`).
 */
export type FeedId = string;

/**
 * A client's last position in a feed.
 */
export type FeedPosition = { epoch: FeedEpoch, seq: number, };

/**
 * `feed/snapshot`: the read model of a scoped feed (terminal screen text,
 * search result set, login flow state, port list).
 */
export type FeedSnapshotParams = { feedId: FeedId, state: JsonValue, };

/**
 * Position of a notification in its feed (P §6.1, X1).
 */
export type FeedStamp = { id: FeedId, epoch: FeedEpoch, seq: number,
/**
 * A frame that stands for the run `from..=seq` (consecutive text appends of one item the writer coalesced). Only a connection
 * that announced `feedRanges` at initialize gets one; resume positions stay single seqs.
 */
from?: number, };

/**
 * Generic subscription to a scoped feed whose id the client already knows
 * (`login:<flowId>`, `media:<jobId>`, `lsp:<root>`).
 */
export type FeedSubscribeParams = { feedId: FeedId, resumeFrom?: FeedPosition, };

export type FeedSubscribeResponse = { subscription: Subscription, };

export type FeedUnsubscribeParams = { feedId: FeedId, };

/**
 * Params of `feedback/upload`.
 */
export type FeedbackUploadParams = { opId: OpId, input: JsonValue, };

/**
 * A frame of a page: a child session and/or a frame id; absent means the main frame.
 */
export type FrameRef = { sessionId?: string, frameId?: string, };

export type FsChangedParams = { watchId: WatchId, changedPaths: Array<string>,
/**
 * `modified` | `removed` | `renamed` | `git` | `overflow`.
 */
kind: string, };

/**
 * Params of `fs/unwatch`.
 */
export type FsUnwatchParams = { watchId: WatchId, };

/**
 * Params of `fs/watch`.
 */
export type FsWatchParams = { watchId: WatchId, path: string, recursive: boolean, };

/**
 * Params of `git/abortOperation`.
 */
export type GitAbortOperationParams = { opId: OpId, cwd: string, };

/**
 * Params of `git/amend`.
 */
export type GitAmendParams = { opId: OpId, cwd: string, message?: string, paths?: Array<string>, expectedHead?: string, };

/**
 * Params of `git/applyPatch`.
 */
export type GitApplyPatchParams = { opId: OpId, cwd: string, path: string, patch: string, reverse?: boolean, };

/**
 * Params of `git/branches`.
 */
export type GitBranchesParams = { cwd: string, };

/**
 * Params of `git/cherryPickCommit`.
 */
export type GitCherryPickCommitParams = { opId: OpId, cwd: string, value: string, };

/**
 * Params of `git/cli/install`.
 */
export type GitCliInstallParams = { opId: OpId, };

/**
 * Params of `git/cliStatus`.
 */
export type GitCliStatusParams = { refresh?: boolean, };

/**
 * Params of `git/commit`.
 */
export type GitCommitParams = { opId: OpId, cwd: string, message: string, };

/**
 * Input of `git/commitPaths` (`gitCommitPaths(cwd, message, paths)`).
 */
export type GitCommitPathsInput = {
/**
 * 1–20 000 characters.
 */
message: string,
/**
 * Repository-relative, 1–500 paths.
 */
paths: Array<string>, };

/**
 * Params of `git/commitPaths`.
 */
export type GitCommitPathsParams = { opId: OpId, cwd: string, input: GitCommitPathsInput, };

/**
 * Params of `git/continue`.
 */
export type GitContinueParams = { opId: OpId, cwd: string, };

/**
 * Params of `git/createTag`.
 */
export type GitCreateTagParams = { opId: OpId, cwd: string, value: string, at: string, };

/**
 * Input of `git/deleteBranch` (`gitDeleteBranch(cwd, branch)`): a local branch.
 */
export type GitDeleteBranchInput = { branch: string, };

/**
 * Params of `git/deleteBranch`.
 */
export type GitDeleteBranchParams = { opId: OpId, cwd: string, input: GitDeleteBranchInput, };

/**
 * Params of `git/deleteTag`.
 */
export type GitDeleteTagParams = { opId: OpId, cwd: string, value: string, };

/**
 * Params of `git/diff`.
 */
export type GitDiffParams = { cwd: string, path: string, staged: boolean, worktreeOnly?: boolean, untracked?: boolean, };

/**
 * Params of `git/fetch`.
 */
export type GitFetchParams = { opId: OpId, cwd: string, };

/**
 * Params of `git/globalConfig/read`.
 */
export type GitGlobalConfigReadParams = Record<string, never>;

/**
 * Params of `git/globalConfig/write`.
 */
export type GitGlobalConfigWriteParams = { opId: OpId, key: string, value: string, };

/**
 * Params of `git/ignore`.
 */
export type GitIgnoreParams = { opId: OpId, cwd: string, path: string, scope?: string, };

/**
 * Params of `git/log`.
 */
export type GitLogParams = { cwd: string, query?: string, skip?: number, limit?: number, };

/**
 * The `git` built-in module: install/enable preference plus local `git` CLI availability.
 */
export type GitModule = { enabled: boolean, installed: boolean, localGitAvailable: boolean, localGitUnavailableCode?: LocalGitUnavailableCode, localGitUnavailableReason?: string,
/**
 * `false` when the look for a `git` executable did not run: `local_git_available` is then unknown, not a Git that is missing
 * (no code is set, so a client that does not know this field reads it as unavailable for the given reason).
 */
localGitChecked?: boolean, };

/**
 * Params of `git/pull`.
 */
export type GitPullParams = { opId: OpId, cwd: string, };

/**
 * Params of `git/push`.
 */
export type GitPushParams = { opId: OpId, cwd: string, };

/**
 * Input of `git/renameBranch` (`gitRenameBranch(cwd, branch, nextBranch)`).
 */
export type GitRenameBranchInput = { branch: string, nextBranch: string, };

/**
 * Params of `git/renameBranch`.
 */
export type GitRenameBranchParams = { opId: OpId, cwd: string, input: GitRenameBranchInput, };

/**
 * Input of `git/requestContext` (`requiredGitRequestContextInput`): the listed
 * repository-relative files (0–500, may be empty) and an optional base branch.
 */
export type GitRequestContextInput = { paths: Array<string>,
/**
 * Absent or empty: no base branch.
 */
base?: string, };

/**
 * Params of `git/requestContext`.
 */
export type GitRequestContextParams = { cwd: string, input: GitRequestContextInput, };

/**
 * Params of `git/resetToCommit`.
 */
export type GitResetToCommitParams = { opId: OpId, cwd: string, value: string, mode: string, confirmedDirty?: boolean, };

/**
 * Params of `git/revertCommit`.
 */
export type GitRevertCommitParams = { opId: OpId, cwd: string, value: string, };

/**
 * Params of `git/revertFile`.
 */
export type GitRevertFileParams = { opId: OpId, cwd: string, path: string, untracked: boolean, mode?: string, };

/**
 * Params of `git/showDiff`.
 */
export type GitShowDiffParams = { cwd: string, hash: string, path: string, };

/**
 * Params of `git/showFile`.
 */
export type GitShowFileParams = { cwd: string, rev: string, path: string, };

/**
 * Params of `git/show`.
 */
export type GitShowParams = { cwd: string, hash: string, };

/**
 * Params of `git/stage`.
 */
export type GitStageParams = { opId: OpId, cwd: string, paths: Array<string>, };

/**
 * Params of `git/stashApply`.
 */
export type GitStashApplyParams = { opId: OpId, cwd: string, ref: string, };

/**
 * Params of `git/stashDrop`.
 */
export type GitStashDropParams = { opId: OpId, cwd: string, ref: string, };

/**
 * Params of `git/stashList`.
 */
export type GitStashListParams = { cwd: string, };

/**
 * Params of `git/stash`.
 */
export type GitStashParams = { opId: OpId, cwd: string, message?: string, };

/**
 * Params of `git/stashPop`.
 */
export type GitStashPopParams = { opId: OpId, cwd: string, };

/**
 * Params of `git/status`.
 */
export type GitStatusParams = { cwd: string, reuseLineStats?: boolean, skipLineStats?: boolean, };

/**
 * Params of `git/sync`.
 */
export type GitSyncParams = { opId: OpId, cwd: string, };

/**
 * Params of `git/undoLastCommit`.
 */
export type GitUndoLastCommitParams = { opId: OpId, cwd: string, expectedHead?: string, };

/**
 * Params of `git/unstage`.
 */
export type GitUnstageParams = { opId: OpId, cwd: string, paths: Array<string>, };

/**
 * Params of `git/unwatch`.
 */
export type GitUnwatchParams = { cwd: string, };

/**
 * Params of `git/watch`.
 */
export type GitWatchParams = { cwd: string, };

/**
 * Params of `github/account`.
 */
export type GithubAccountParams = Record<string, never>;

/**
 * Params of `github/install`.
 */
export type GithubInstallParams = { opId: OpId, };

/**
 * Params of `github/login/cancel`.
 */
export type GithubLoginCancelParams = { opId: OpId, flowId: LoginFlowId, };

/**
 * Params of `github/login/openBrowser`.
 */
export type GithubLoginOpenBrowserParams = { opId: OpId, flowId: LoginFlowId, };

/**
 * Params of `github/login/start`.
 */
export type GithubLoginStartParams = { opId: OpId, openBrowser?: boolean, };

/**
 * Params of `github/login/status`.
 */
export type GithubLoginStatusParams = { flowId: LoginFlowId, };

/**
 * Params of `github/logout`.
 */
export type GithubLogoutParams = { opId: OpId, };

/**
 * Params of `github/pr/checkout`.
 */
export type GithubPrCheckoutParams = { opId: OpId, cwd: string, value: JsonValue, };

/**
 * Params of `github/pr/create`.
 */
export type GithubPrCreateParams = { opId: OpId, cwd: string, value: JsonValue, };

/**
 * Params of `github/pr/defaultBranch`.
 */
export type GithubPrDefaultBranchParams = { cwd: string, };

/**
 * Params of `github/pr/diff`.
 */
export type GithubPrDiffParams = { cwd: string, value: JsonValue, };

/**
 * Params of `github/pr/list`.
 */
export type GithubPrListParams = { cwd: string, };

/**
 * Params of `github/pr/merge`.
 */
export type GithubPrMergeParams = { opId: OpId, cwd: string, value: JsonValue, method: JsonValue,
/**
 * The head commit the caller saw: GitHub refuses the merge once the pull request has another.
 */
expectedHead?: string, };

/**
 * Params of `github/pr/view`.
 */
export type GithubPrViewParams = { cwd: string, value: JsonValue, };

/**
 * Params of `github/request`.
 */
export type GithubRequestParams = { opId: OpId, cwd: string, input: JsonValue, };

/**
 * Params of `github/star`.
 */
export type GithubStarParams = { opId: OpId, };

/**
 * Params of `github/starStatus`.
 */
export type GithubStarStatusParams = Record<string, never>;

/**
 * Params of `github/status`.
 */
export type GithubStatusParams = { refresh?: boolean, };

export type GpuVendor = "NVIDIA" | "Apple";

/**
 * A held request of an unattended run (Node `meta.heldRequest`, `normalizeHeldRequest`). The
 * desktop paints a pending one as an approval card and answers it with `id` through the
 * ordinary approval call; `status` and `device` show how it settled.
 */
export type HeldRequest = { id: string, status: HeldRequestStatus, agentId: string,
/**
 * `approval` unless the request says otherwise.
 */
kind: string, tool: string, target: string, reason: string,
/**
 * The outbound text the card may show; never a secret.
 */
payload?: string, action?: string, account?: string, editable?: Array<string>, details?: { [key in string]?: string },
/**
 * The remember scopes the request allows.
 */
remember?: Array<string>, run: HeldRun, expiresAt?: number, device?: string, };

export type HeldRequestStatus = "pending" | "approved" | "denied" | "expired";

/**
 * The run that was held.
 */
export type HeldRun = { kind: HeldRunKind, name: string, sessionId?: string, };

export type HeldRunKind = "schedule" | "webhook" | "room";

/**
 * One session whose own Browser Use is paused by an open takeover card.
 */
export type HeldTakeover = { sessionId: string,
/**
 * The request id of the takeover the hold is named by (the oldest of the session).
 */
takeoverId: string,
/**
 * What it waits on (`takeoverStep`).
 */
step: string,
/**
 * The surface of that takeover.
 */
surface: TakeoverSurface, };

export type HistoryResetReason = "rewind" | "clear";

/**
 * `host/browser/cdp/send`: refused with -32015 for the methods in `BROWSER_ENGINE_CDP_REFUSED`.
 */
export type HostBrowserCdpSendParams = { pageId: string, sessionId?: string, method: string, params?: JsonValue, timeoutMs?: number, expect?: Precondition, };

export type HostBrowserCdpSendResult = { result: JsonValue, facts: PageFacts, };

/**
 * `host/browser/cookies`.
 */
export type HostBrowserCookiesParams = { pageId: string, op: BrowserCookiesOp, urls?: Array<string>, cookie?: JsonValue, name?: string, };

export type HostBrowserCookiesResult = { cookies?: Array<JsonValue>,
/**
 * How many cookies matched; `cookies` lists at most 200 of them.
 */
total?: number, facts: PageFacts, };

/**
 * `host/browser/credentials/fill`: the page is held to `expect` while the password is written.
 */
export type HostBrowserCredentialsFillParams = { pageId: string, account: string, expect?: Precondition, };

export type HostBrowserCredentialsFillResult = { usernameFilled: boolean, passwordFilled: boolean,
/**
 * `no-password-field` when the page has no visible password field of its own document.
 */
reason?: string, facts: PageFacts, };

/**
 * `host/browser/downloads`.
 */
export type HostBrowserDownloadsParams = { sessionId: string, op: BrowserDownloadsOp, since?: number, id?: string, };

export type HostBrowserDownloadsResult = { items: Array<DownloadItem>, blob?: BrowserBlobRef, };

/**
 * `host/browser/emulation`: `overrides: null` clears them.
 */
export type HostBrowserEmulationParams = { pageId: string, overrides: EmulationSpec | null, };

export type HostBrowserEmulationResult = { applied: EmulationSpec | null,
/**
 * What the host configured, in the command's words (`userAgent`, `locale=ko-KR`, `media`, ...), the siblings of a group the page kept included.
 * Absent when overrides were cleared.
 */
labels?: Array<string>, facts: PageFacts, };

/**
 * `host/browser/events` (host to core notification): ordered with the page's other notifications on the same writer; a batch stays under 200 KiB serialized.
 */
export type HostBrowserEventsParams = { pageId: string, seq: number, events: Array<BrowserEngineEvent>, };

/**
 * `host/browser/frame` (host → core notification, Node's `browserRemoteFrame` desktop operation): a frame of a viewed
 * session (`DesktopRemoteBrowserStreamFrame`) without its picture bytes. When `frame.image` is present (`{mimeType:
 * "image/jpeg"}`, no `data`), the picture is the next X17 frame of the session's stream on the same connection, and the
 * core sends the frame once it has the picture; a frame without `image` carries facts only.
 */
export type HostBrowserFrameParams = {
/**
 * The session, as in `host/browser/viewFrames`.
 */
tabId: string, frame: JsonValue, };

/**
 * `host/browser/initScripts`.
 */
export type HostBrowserInitScriptsParams = { pageId: string, op: BrowserListOp, source?: string, id?: string, };

export type HostBrowserInitScriptsResult = { id?: string, scripts?: Array<BrowserInitScript>, };

/**
 * `host/browser/input/batch`: the steps run in order; the batch stops at a dialog.
 */
export type HostBrowserInputBatchParams = { pageId: string, steps: Array<InputStep>, stopOnDialog: boolean, timeoutMs: number, expect: Precondition,
/**
 * The steps change what an element holds (a checkbox they click): a batch that completes counts as the agent's edit of the document.
 */
edits?: boolean, };

export type HostBrowserInputBatchResult = { outcome: BrowserInputOutcome, completedSteps: number, timing: BrowserInputTiming, facts: PageFacts, };

/**
 * `host/browser/intercept`.
 */
export type HostBrowserInterceptParams = { pageId: string, op: BrowserInterceptOp, rule?: InterceptRule, id?: string, };

export type HostBrowserInterceptResult = { id?: string, rules?: Array<InterceptRule>, };

/**
 * `host/browser/lease/release` (core to host notification): the lease on a page ended.
 */
export type HostBrowserLeaseReleaseParams = { pageId: string, leaseId: string, };

/**
 * Params of `host/browser/liveControl` (core → host): a live-view control that is not page
 * input. The page input itself goes as `host/browser/command{action:"input"}`. The result is null;
 * a failure is a JSON-RPC error.
 */
export type HostBrowserLiveControlParams = { sessionId: string, kind: LiveControlKind, request: JsonValue, };

/**
 * `host/browser/page/dialog/answer`.
 */
export type HostBrowserPageDialogAnswerParams = { pageId: string, accept: boolean, promptText?: string, expect: Precondition, };

export type HostBrowserPageDialogAnswerResult = { answered: boolean, facts: PageFacts, };

/**
 * `host/browser/page/domQuiet`.
 */
export type HostBrowserPageDomQuietParams = { pageId: string, quietMs: number, timeoutMs: number, };

export type HostBrowserPageDomQuietResult = { quiet: boolean, mutations: number, facts: PageFacts, };

/**
 * `host/browser/page/eval`.
 */
export type HostBrowserPageEvalParams = { pageId: string, expression: string, frame?: FrameRef, awaitPromise?: boolean, returnByValue?: boolean, world?: BrowserEvalWorld, timeoutMs: number, expect?: Precondition,
/**
 * The caller holds refs it would keep if the script left the page alone: the host reads the page's observation revision (after a render checkpoint)
 * before and after the script and answers `unchanged`.
 */
checkUnchanged?: boolean, };

export type HostBrowserPageEvalResult = { value?: JsonValue, exception?: BrowserExceptionDetails,
/**
 * With `checkUnchanged`: the script left the document, URL, DOM, scroll and input as they were, opened no popup and raised no dialog. Absent when it
 * was not asked, or the page could not be read before or after (a frame that never confirmed its render checkpoint is unknown, not unchanged).
 */
unchanged?: boolean, facts: PageFacts, };

/**
 * `host/browser/page/facts` (host to core notification).
 */
export type HostBrowserPageFactsParams = { pageId: string, seq: number, facts: PageFacts, };

/**
 * The result of every call that answers with the page's facts alone.
 */
export type HostBrowserPageFactsResult = { facts: PageFacts, };

/**
 * `host/browser/page/navigate`.
 */
export type HostBrowserPageNavigateParams = { pageId: string, kind: BrowserNavigateKind, url?: string, mailLink?: BrowserMailLink, expect: Precondition, };

export type HostBrowserPageNavigateResult = { facts: PageFacts, refused?: BrowserNavigateRefusal, };

/**
 * `host/browser/page` (host → core notification): what a viewed browser page shows now — the
 * document and the geometry its stream locked (Node's `source.page()` and
 * `remoteMedia.geometryChanged`). `geometry` is `null` when the stream ended. The core's X17
 * frames carry pixels only; the phone's input coordinates need this.
 */
export type HostBrowserPageParams = {
/**
 * The browser session a phone streams (`sessionId` of its `browser/stream`; the source
 * `browser:<id>` of its live-view signals), as in `host/browser/viewFrames`.
 */
tabId: string, documentId?: string,
/**
 * `{generation, cssWidth, cssHeight, deviceScaleFactor, pixelWidth, pixelHeight}`.
 */
geometry?: JsonValue, };

/**
 * `host/browser/page/read`.
 */
export type HostBrowserPageReadParams = { pageId: string, kind: BrowserPageReadKind, options?: BrowserPageReadOptions, };

export type HostBrowserPageReadResult = { payload: JsonValue, truncated: boolean, facts: PageFacts, };

/**
 * `host/browser/page/renderCheckpoint`.
 */
export type HostBrowserPageRenderCheckpointParams = { pageId: string, timeoutMs: number, };

export type HostBrowserPageRenderCheckpointResult = { reached: boolean, facts: PageFacts, };

/**
 * `host/browser/page/stop`.
 */
export type HostBrowserPageStopParams = { pageId: string, };

/**
 * `host/browser/page/sync`: resync after a seq gap.
 */
export type HostBrowserPageSyncParams = { pageId: string, };

export type HostBrowserPageSyncResult = { facts: PageFacts,
/**
 * The console ledger's floor; the core resets its cursors to it.
 */
consoleFloor: number, };

/**
 * `host/browser/pages/close`.
 */
export type HostBrowserPagesCloseParams = { pageId: string, reason: BrowserPageCloseReason, };

export type HostBrowserPagesCloseResult = { closed: boolean, nextActivePageId?: string, };

/**
 * `host/browser/pages/list`.
 */
export type HostBrowserPagesListParams = { sessionId: string, };

export type HostBrowserPagesListResult = { pages: Array<PageDescriptor>, activePageId?: string, };

/**
 * `host/browser/pages/resolve` (core to host): the page a session's command works on, opened or adopted when needed.
 */
export type HostBrowserPagesResolveParams = { sessionId: string, background?: boolean, tab?: BrowserTabSelector, open?: BrowserOpenSpec, adopt?: boolean, lease?: BrowserLeaseSpec, };

export type HostBrowserPagesResolveResult = { page: PageDescriptor, leaseId?: string,
/**
 * Set when the call revealed the page (`open.reveal`).
 */
placement?: BrowserPlacement, };

/**
 * `host/browser/pages/surface`: show, hide or hand off the pane (the host also sends `host/browser/surface`).
 */
export type HostBrowserPagesSurfaceParams = { sessionId: string, op: BrowserSurfaceOp, pageId?: string, };

export type HostBrowserPagesSurfaceResult = { facts?: PageFacts,
/**
 * Set by `reveal` of a page the session owns.
 */
placement?: BrowserPlacement, };

/**
 * `host/browser/performance`.
 */
export type HostBrowserPerformanceParams = { pageId: string, op: BrowserPerformanceOp, categories?: Array<string>, exportPath?: string,
/**
 * Save the redacted trace in the host's own trace folder (the old `saveTrace`); `export_path` names another absolute folder instead.
 */
saveTrace?: boolean, };

export type HostBrowserPerformanceResult = { metrics?: JsonValue, summary?: JsonValue, exportedTo?: string, };

/**
 * `host/browser/ref/call`: a function called on the element a snapshot ref names.
 */
export type HostBrowserRefCallParams = { pageId: string, snapshotId: string, ref: string, functionDeclaration: string, args?: Array<JsonValue>, returnByValue?: boolean, timeoutMs?: number, expect?: Precondition,
/**
 * The function writes to the element: unless it throws, refuses (`error`) or answers `unchanged: true`, the host counts the call
 * as the agent's edit of the document.
 */
edits?: boolean, };

export type HostBrowserRefCallResult = { value?: JsonValue, exception?: BrowserExceptionDetails,
/**
 * Where the cross-origin frame the ref lives in sits in the top viewport (absent in the top document, whose points need no offset).
 */
frameOffset?: BrowserFrameOffset, facts: PageFacts, };

/**
 * `host/browser/ref/mint` (core to host): the refs of the top-document nodes a CSS selector names, on a page whose refs come from the accessibility
 * tree. A node the snapshot lists keeps its ref; any other gets one minted in the host's ref table, bound like a listed one, so `ref/call` and the
 * pointer resolve it the same way.
 */
export type HostBrowserRefMintParams = { pageId: string, snapshotId: string, selector: string,
/**
 * More matches than this answer only their count.
 */
limit: number, expect?: Precondition, };

export type HostBrowserRefMintResult = {
/**
 * How many nodes the selector matched.
 */
count: number,
/**
 * In document order; empty past the limit.
 */
matches: Array<BrowserMintedRef>,
/**
 * The page's own message when the selector is not valid CSS.
 */
invalid?: string, facts: PageFacts, };

/**
 * `host/browser/revision`.
 */
export type HostBrowserRevisionParams = { pageId: string, };

/**
 * `revision` is the number a snapshot answers as its `revision` (the sum of every frame's DOM-change counter); `observation` is the
 * whole revision string, as a snapshot answers it.
 */
export type HostBrowserRevisionResult = { revision: number, observation?: string, facts: PageFacts, };

/**
 * `host/browser/screenshot`.
 */
export type HostBrowserScreenshotParams = { pageId: string, format: BrowserImageFormat, quality?: number, fullPage?: boolean, clip?: BrowserScreenshotClip, background?: boolean,
/**
 * Never spill to the blob store; return inline bytes only (ephemeral approval card snapshots).
 */
inlineOnly?: boolean, };

export type HostBrowserScreenshotResult = { mimeType: string, width: number, height: number,
/**
 * Base64, only when the encoded picture is 128 KiB or less.
 */
data?: string, blob?: BrowserBlobRef,
/**
 * True when an element crop was cut by the viewport or the page (the old "partial" note); absent for a whole picture.
 */
partial?: boolean,
/**
 * Set when a full page past the image limits was delivered scaled down; absent for a picture at the page's own size.
 */
scaledFrom?: BrowserScreenshotScale, facts: PageFacts, };

/**
 * `host/browser/signIn`. `turn` is the session's running turn (what a sign-in remembers is per turn); `action` and `command` (its `ref`,
 * `target`, `text` and `fields`) go with `beforeAction`; `explicitFill` marks a command that filled a saved account, which no automatic
 * sign-in follows.
 */
export type HostBrowserSignInParams = { sessionId: string, pageId: string, op: BrowserSignInOp, turn?: number, action?: string, command?: JsonValue, explicitFill?: boolean, };

/**
 * `note`: the saved-login line of a sign-in the host made on the page (or the line that hands it to the person); the engine puts a fresh
 * observation behind it. `line`: the "Linked sign-in:" line of the identity a provider flow last used here.
 */
export type HostBrowserSignInResult = { note?: string, line?: string,
/**
 * The page facts the host answers every page request with (the sign-in may have moved the page).
 */
facts?: PageFacts, };

/**
 * `host/browser/snapshot`.
 */
export type HostBrowserSnapshotParams = { pageId: string, mode: BrowserSnapshotMode, query?: string, maxElements?: number, textChars?: number, frame?: FrameRef, };

export type HostBrowserSnapshotResult = { snapshotId: string, documentId: string, revision: number,
/**
 * The whole observation revision of the page (every frame's document, viewport, scroll position, DOM-change counter and scroller counters,
 * `|`-separated); the core judges "no observable change" by it. Absent from an older host.
 */
observation?: string, payload: BrowserSnapshotPayload, warnings: Array<string>, facts: PageFacts, };

/**
 * `host/browser/storage`.
 */
export type HostBrowserStorageParams = { pageId: string, op: BrowserStorageOp, area: BrowserStorageArea, key?: string, value?: string, };

export type HostBrowserStorageResult = { entries?: JsonValue, facts: PageFacts, };

/**
 * `host/browser/surface` (host → core notification): the window process's browser host asked its
 * window to reveal or hide a session's browser surface (`browserRemoteOpen`). The core publishes
 * it as `ui/openRequested { kind: "browser" }` so every attached client, paired phones included,
 * opens the same surface. Fields are `UiOpenBrowser`'s.
 */
export type HostBrowserSurfaceParams = { sessionId: string, reveal?: boolean, hide?: boolean, handoff?: boolean, tabId?: string, title?: string, error?: string, };

/**
 * `host/browser/turn`.
 */
export type HostBrowserTurnParams = { sessionId: string, op: BrowserTurnOp, turn?: number,
/**
 * The turn ended badly (its pages were released by the engine).
 */
aborted?: boolean, };

export type HostBrowserTurnResult = {
/**
 * How many pages the host's own turn bookkeeping closed (the engine closes the pages it owns itself).
 */
closed: number, };

/**
 * `host/browser/upload`.
 */
export type HostBrowserUploadParams = { pageId: string, route: BrowserUploadRoute, snapshotId?: string, ref?: string, files: Array<string>, receiverKey: string, expect: Precondition, };

/**
 * `host/browser/upload/receiver`: the frame document that would receive an upload now. With a `ref`, the document the element lives in, read from the
 * element itself (the same frame of the same origin and a cross-origin one are told apart; a reload to the same URL is a new document); without one,
 * the document of the picker the page already opened. `key` is what an approval binds and `host/browser/upload` compares again before it dispatches;
 * `url` is what the approval card shows. A document that cannot be identified is a -32000 failure.
 */
export type HostBrowserUploadReceiverParams = { pageId: string,
/**
 * The snapshot the ref belongs to; read only with a ref.
 */
snapshotId?: string, ref?: string, expect?: Precondition, };

export type HostBrowserUploadReceiverResult = { key: string, url: string, facts: PageFacts, };

export type HostBrowserUploadResult = { dispatched: boolean, verified: boolean, receiver?: BrowserUploadReceiver, facts: PageFacts, };

/**
 * `host/browser/userInput` (host to core notification): the person holds the page, or lets go.
 */
export type HostBrowserUserInputParams = { pageId: string, seq: number, held: boolean, until?: number, reason: BrowserUserInputReason, };

/**
 * A subscriber change → `on` with the largest options of the session's subscribers, last subscriber gone → `off`
 * (SPEC §4.7.3; Node's `browserRemote('stream', [sessionId, options | null])`).
 */
export type HostBrowserViewFramesParams = { tabId: string,
/**
 * The X17 `streamId` the host stamps on this tab's frames.
 */
streamId: number, on: boolean,
/**
 * The largest `{maxWidth, maxHeight, fit?}` of the session's subscribers (Node's `largest`, `remote-browser-streams.ts`);
 * `null` with `on: false`.
 */
request: JsonValue, };

/**
 * The desktop host role (DS §12.2): what this connection serves for the core.
 */
export type HostCapabilities = {
/**
 * In-app browser: `host/browser/command`, `item/browser/requestApproval` presentation.
 */
browser: boolean, visualize: boolean,
/**
 * OS toast and sound: `host/notification/show`.
 */
notifications: boolean,
/**
 * `host/systemProxy/resolve`.
 */
systemProxy: boolean,
/**
 * Sends `host/power`.
 */
power: boolean,
/**
 * May send X17 binary media frames.
 */
media: boolean,
/**
 * Desktop updater: `host/update/command`, sends `host/update/report`.
 */
updater: boolean,
/**
 * File snapshots and the local page server.
 */
files: boolean,
/**
 * Computer Use screen reads: `host/computer/capture`, `host/computer/displays`.
 */
computer: boolean,
/**
 * Window objects of the desktop: `host/window/open`, `host/window/close`, `host/window/focus`; sends `host/window/closed`.
 */
windows: boolean,
/**
 * The browser engine lane (`host/browser/*`, version 1); absent = the `host/browser/command` forward path.
 */
browserEngine?: BrowserEngineCapability, };

/**
 * Claims the host role for this install (`hostId` generated per install).
 */
export type HostClaimParams = { hostId: HostId,
/**
 * Where the desktop keeps the server cores and the askpass helper the core launches.
 */
resources?: HostClaimResources,
/**
 * The `host/*` methods this claimant serves. Absent: every method of the capabilities declared in `capabilities.host`
 * (the boolean routing); present: a request for a method not listed is not sent to this claimant (`unsupportedMethod`).
 */
serves?: Array<string>, };

/**
 * Where the desktop keeps what the core launches: `host/claim` `resources`. The core reads them after the environment
 * variables `MIXDOG_SERVER_CORES_DIR` and `MIXDOG_ASKPASS_HELPER`.
 */
export type HostClaimResources = {
/**
 * The server cores a connection installs on a server.
 */
serverCoresDir?: string,
/**
 * The `mixdog-askpass` binary ssh runs as `SSH_ASKPASS`.
 */
askpassHelper?: string, };

/**
 * Params of `host/browser/command` (core → host): a browser action on the pages of `threadId`, with its input. The host
 * answers with the action's result, which may carry the desktop's `BrowserCommandTiming` as `timing`, or fails it with the
 * JSON-RPC error -32000, whose message is already redacted and whose `data.timing` is the failed command's
 * `BrowserCommandTiming`. Both timings are diagnostics: the core writes them to its agent trace (`browser_timing` rows)
 * and never shows them to the model.
 */
export type HostCommandParams = { action: string, input?: JsonValue, threadId?: ThreadId,
/**
 * Set by the core of the desktop's own PC on an action it asks for itself (a secret's page, a saved login), and never on a
 * command it forwards: the desktop runs such an action only with it.
 */
internal?: boolean, };

/**
 * What became of an `appInput`.
 */
export type HostComputerAppInputEffect = "delivered" | "not_editable" | "click_unconfirmed" | "window_gone" | "refused";

/**
 * What the desktop saw of the typing target.
 */
export type HostComputerAppInputEvidence = { editable?: boolean, focusedRole?: string, };

/**
 * What `host/computer/appInput` does.
 */
export type HostComputerAppInputOp = "key" | "type" | "click" | "move" | "wheel";

/**
 * Params of `host/computer/appInput` (core -> host): input into one of the desktop's own windows, delivered through its
 * renderer without OS focus or the pointer. The desktop answers -32602 when `windowId` is not app-owned. A member an
 * `op` does not use is absent.
 */
export type HostComputerAppInputParams = { sessionThreadId: ThreadId, windowId: string, op: HostComputerAppInputOp,
/**
 * `key`: the normalized chord, e.g. `ctrl+a`.
 */
keys?: string,
/**
 * `type`: the text.
 */
text?: string,
/**
 * `click`, `move`, `wheel`: physical pixels relative to the window's bounds.
 */
x?: number, y?: number, button?: HostComputerButton,
/**
 * `click`: 1..=3.
 */
clicks?: number,
/**
 * `wheel`: signed notches.
 */
dx?: number, dy?: number,
/**
 * `wheel`: the modifiers held while it turns, e.g. `ctrl+shift`.
 */
modifiers?: string, };

/**
 * Result of `host/computer/appInput`.
 */
export type HostComputerAppInputResult = { delivered: boolean, effect: HostComputerAppInputEffect, evidence?: HostComputerAppInputEvidence,
/**
 * Where the arrow now stands.
 */
cursor?: HostComputerPoint,
/**
 * `key`, delivered: the key presses sent.
 */
presses?: number,
/**
 * Delivered: the renderer's process.
 */
pid?: number,
/**
 * `click_unconfirmed` and `refused`: the code the refusal carries (`typing_target_unconfirmed`, `background_unsupported`).
 */
code?: string,
/**
 * `click_unconfirmed` and `refused`: the desktop's words for it.
 */
text?: string,
/**
 * `click_unconfirmed`: whether input was accepted for delivery; absent when unknown.
 */
deliveryAccepted?: boolean,
/**
 * `click_unconfirmed`: whether input may have gone out.
 */
inputMayHaveExecuted?: boolean, };

/**
 * One window of the desktop itself. The overlay, pill and indicator windows are not listed: they stay in
 * `host/computer/internalWindows`.
 */
export type HostComputerAppWindow = {
/**
 * Spelled as the helper spells it: `hwnd:0x..`, `cg:<n>` or `x11:0x..`.
 */
windowId: string, kind: HostComputerAppWindowKind, title: string, bounds: HostComputerBounds, scaleFactor: number, displayId: string, focused: boolean, };

/**
 * What an app-owned window is.
 */
export type HostComputerAppWindowKind = "main" | "browser_guest" | "aux";

/**
 * Params of `host/computer/appWindows` (core -> host): none.
 */
export type HostComputerAppWindowsParams = Record<string, never>;

/**
 * Result of `host/computer/appWindows`.
 */
export type HostComputerAppWindowsResult = { windows: Array<HostComputerAppWindow>, };

/**
 * Bytes the host put in the core's blob store with `blob/put` before it answered.
 */
export type HostComputerBlob = { digest: BlobDigest, byteLength: number, mimeType: string, };

/**
 * A rectangle in physical pixels.
 */
export type HostComputerBounds = { x: number, y: number, width: number, height: number, };

/**
 * A pointer button.
 */
export type HostComputerButton = "left" | "right" | "middle";

/**
 * Params of `host/computer/capture` (core → host): the `capture` command exactly as the loopback bridge was
 * posted it (`computer-bridge/client.mjs`: the host command plus `session_id`).
 */
export type HostComputerCaptureParams = { command: JsonValue, };

/**
 * Result of `host/computer/capture`: the computer host's reply value (`{ text, image? }`), as the bridge's
 * `{ ok: true, value }` carried it. A command the host refused is a JSON-RPC error carrying the host's message.
 */
export type HostComputerCaptureResult = { text: string, image?: HostComputerImage, };

/**
 * Params of `host/computer/command` (core -> host, dual path only): a whole bridge command, as
 * `computer-bridge/client.mjs` posts it. Answered only while the desktop runs the legacy Windows PowerShell host.
 */
export type HostComputerCommandParams = { sessionThreadId: ThreadId, command: JsonValue, };

/**
 * Result of `host/computer/command`: the host's value as the bridge's `{ ok, value }` carried it.
 */
export type HostComputerCommandResult = { ok: boolean, text?: string, imageBlob?: HostComputerBlob, frame?: HostComputerFrame, isError?: boolean, error?: string, };

/**
 * Params of `host/computer/cursorPrepare` (core -> host): ready the agent's arrow before the first pointer input of a
 * session. The desktop answers within 750 ms (`overlay/cursor-readiness.ts`); the core waits at most 900 ms and goes
 * on without it.
 */
export type HostComputerCursorPrepareParams = { sessionThreadId: ThreadId, windowId?: string, x: number, y: number, };

/**
 * Result of `host/computer/cursorPrepare`.
 */
export type HostComputerCursorPrepareResult = { state: HostComputerCursorState, };

/**
 * How ready the arrow is.
 */
export type HostComputerCursorState = "ready" | "unavailable" | "timeout";

/**
 * One display of `host/computer/displays` (`computer/host/display-reads.ts` `readDisplays`).
 */
export type HostComputerDisplay = { index: number, id: string, primary: boolean, scale_factor: number, width: number, height: number,
/**
 * The display's origin in native desktop coordinates (`nativeDisplayGeometry`, physical pixels on Windows and Linux).
 * Absent from an older desktop's list: a display at 0,0.
 */
x: number, y: number,
/**
 * The OS's name for the display; absent from an older desktop's list.
 */
label?: string | null, };

/**
 * A display to capture: by id, by index, or (both absent) the primary one.
 */
export type HostComputerDisplayTarget = { displayId?: string, index?: number, };

/**
 * Params of `host/computer/displays` (core → host): none.
 */
export type HostComputerDisplaysParams = Record<string, never>;

/**
 * Params of `host/computer/foregroundLease` (core → host): one foreground-lock request of a Computer Use helper. Windows
 * lets only a process that may set the foreground take the lock, which while the user works in a Mixdog window is the
 * desktop, so the core relays the request there (`foreground-lock-host.ts` `handle`). A number the op does not use is 0.
 */
export type HostComputerForegroundLeaseParams = { op: HostComputerLeaseOp,
/**
 * The helper that asks: the core's id for it, never reused (`LeaseWorker.instance`).
 */
instance: string,
/**
 * The helper's request in flight that asks, 1..2^31-1.
 */
action: number,
/**
 * The ask's number within that request, 1..2^31-1.
 */
seq: number,
/**
 * `acquire`: the longest the lock may be held, 1..1000 ms.
 */
holdMs: number,
/**
 * `acquire`: when the helper stops waiting for the answer, in ms on QueryPerformanceCounter.
 */
answerBy: number,
/**
 * `release`: the lease it ends; 0 when the helper was told none.
 */
lease: number, };

/**
 * Result of `host/computer/foregroundLease`, the reply lines of `foreground-lock-host.ts`: `ack` answers an `acquire`
 * (`ack <action> <seq> <lease> <answer> <deadline>` on the helper's stdin), `released` a `release`
 * (`released <action> <seq> <lease> <outcome>`); `unavailable` says no lease owner serves the desktop. A member the kind
 * does not carry is absent.
 */
export type HostComputerForegroundLeaseResult = { kind: HostComputerLeaseReplyKind,
/**
 * `ack`, `unavailable`: `locked`, `refused`, `busy`, `quarantined`, `expired` or `unavailable`.
 */
answer?: string,
/**
 * `ack`, `released`: the lease; 0 when none was taken.
 */
lease?: number,
/**
 * `ack`: when the lease ends, in ms on QueryPerformanceCounter; 0 when none was taken.
 */
deadlineAt?: number,
/**
 * `released`: `released`, `unknown`, `failed` or `none`.
 */
outcome?: string,
/**
 * `unavailable`: why no lease owner answered.
 */
reason?: string,
/**
 * The desktop's facts for the request (`takeFacts`), for the helper's `foreground_lock.host`.
 */
facts?: JsonValue, };

/**
 * Structured frame geometry and source returned alongside a `host/computer/command` reply,
 * including `image_output: "file"` replies that omit inline image bytes.
 */
export type HostComputerFrame = { id: string, width: number, height: number, kind: HostComputerFrameKind, sourceId?: string, windowId?: string, displayId?: string, };

/**
 * Whether a computer frame was captured from a window or a display.
 */
export type HostComputerFrameKind = "window" | "screen";

/**
 * The image of a computer host reply: its media type and base64 bytes.
 */
export type HostComputerImage = { mimeType: string, data: string, };

/**
 * Params of `host/computer/internalWindows` (core → host): none.
 */
export type HostComputerInternalWindowsParams = Record<string, never>;

/**
 * Result of `host/computer/internalWindows`: the desktop's own Computer Use windows (overlay, pill, indicator), which no
 * window list may show (`overlay/internal-windows.ts`).
 */
export type HostComputerInternalWindowsResult = {
/**
 * Their ids as the helper names windows (`hwnd:0x…`), matched without regard to case (`normalizedWindowId`).
 */
windowIds: Array<string>, };

/**
 * What a `host/computer/foregroundLease` request does (`foreground-lock-host.ts` `LeaseThreadRequest`): `acquire` and
 * `release` relay a helper's `@@MIXDOG_FGLOCK@@` line; `gone` says the helper exited, so a lease it holds ends now
 * (`workerGone`).
 */
export type HostComputerLeaseOp = "acquire" | "release" | "gone";

/**
 * How the desktop answered a `host/computer/foregroundLease`.
 */
export type HostComputerLeaseReplyKind = "ack" | "released" | "unavailable";

/**
 * Params of `host/computer/permissions` (core -> host): `request` asks macOS to show its own prompts
 * (`requestComputerPermissions`) before the grants are read; absent or false only reads.
 */
export type HostComputerPermissionsParams = { request?: boolean, };

/**
 * Result of `host/computer/permissions`: the grants as the desktop reads them (`host/permission-reads.ts`). Each is the
 * host's own word: `granted`, `denied`, `not-determined`, `restricted`, `not_required_on_windows`,
 * `target_integrity_dependent`, `accessibility_dependent` or a Linux capability state; the core matches the ones it knows.
 */
export type HostComputerPermissionsResult = { screenCapture: string, accessibility: string, input: string,
/**
 * Linux only: each capability's probed readiness, structurally.
 */
linux?: JsonValue, };

/**
 * One backend the host tried for a capture.
 */
export type HostComputerPixelsAttempt = { backend: string, ok: boolean, reason?: string, };

/**
 * How the pixels of `host/computer/pixels` are taken.
 */
export type HostComputerPixelsBackend = "screen" | "app_owned" | "composited";

/**
 * The encoding of `host/computer/pixels`.
 */
export type HostComputerPixelsFormat = "jpeg" | "png";

/**
 * Params of `host/computer/pixels` (core -> host): one capture, encoded by the desktop, which uploads the bytes with
 * `blob/put` before it answers. Replaces `host/computer/capture` for display and app-owned pixels. Errors are -32000
 * with `data.code` `computer_capture_unavailable`, `computer_capture_permission` or `computer_window_gone`.
 */
export type HostComputerPixelsParams = { sessionThreadId?: ThreadId, target: HostComputerPixelsTarget, backend: HostComputerPixelsBackend, maxWidth: number, maxHeight?: number, format: HostComputerPixelsFormat,
/**
 * 1..=100.
 */
quality: number,
/**
 * The part of the display to capture, in physical pixels of the screen (the display's origin included): the core's display
 * zoom asks for the region at full resolution and answers `source` with the rectangle delivered, which must equal the region.
 * Absent = the whole display (g25-fu-cu-b, s3-10).
 */
region?: HostComputerPixelsRegion, };

/**
 * A rectangle of a display in physical pixels of the screen.
 */
export type HostComputerPixelsRegion = { x: number, y: number, width: number, height: number, };

/**
 * Result of `host/computer/pixels`.
 */
export type HostComputerPixelsResult = { blob: HostComputerBlob, captureWidth: number, captureHeight: number, source: HostComputerPixelsSource,
/**
 * The backend that produced the pixels.
 */
backend: string,
/**
 * Epoch ms.
 */
capturedAt: number, attempts: Array<HostComputerPixelsAttempt>, };

/**
 * What was captured, in physical pixels of the screen.
 */
export type HostComputerPixelsSource = { x: number, y: number, width: number, height: number, scaleFactor: number, displayId: string | null, windowId: string | null, };

/**
 * What `host/computer/pixels` captures, by `kind`.
 */
export type HostComputerPixelsTarget = { "kind": "display" } & HostComputerDisplayTarget | { "kind": "window" } & HostComputerWindowTarget;

/**
 * A point in physical pixels.
 */
export type HostComputerPoint = { x: number, y: number, };

/**
 * Params of `host/computer/pointerFeedback` (core → host): a helper's pointer progress, which the overlay draws as the
 * agent's arrow. Each event is a `@@MIXDOG_POINTER@@` line the core checked against the request it belongs to
 * (`worker-pool.ts` `reportPointerProgress`). The host answers `null`.
 */
export type HostComputerPointerFeedbackParams = { sessionId: ThreadId,
/**
 * In the helper's order, each with what `publishPointerProgress` takes: `x`, `y`, `held`, `phase`, `mode` and
 * `windowId`.
 */
events: Array<JsonValue>, };

/**
 * Params of `host/computer/processFate` (core -> host): the OS's answer about one process on the desktop's machine, read by the
 * desktop's own computer host, so the core can bind a saved-login owner to its process when the desktop runs the commands.
 * `created` is the process's creation time (a FILETIME as decimal text; empty: whichever process has `pid` now).
 */
export type HostComputerProcessFateParams = { pid: bigint, created: string, };

/**
 * Result of `host/computer/processFate`: the process's state and its creation time when it could be read (empty otherwise).
 */
export type HostComputerProcessFateResult = { state: HostComputerProcessState, created: string, };

/**
 * What the OS says of the process: `unknown` is never read as ended.
 */
export type HostComputerProcessState = "running" | "ended" | "unknown";

/**
 * Params of `host/computer/revokeScopes` (core -> host): automation scopes Computer Use switched off has revoked. Every other
 * `host/computer/*` request of a session names its scope as `automationScope` (a whole number); the desktop keeps a revocable
 * context per scope and connection, commits its effects under it, and answers this once its contexts of `scopes` refuse every
 * effect. A revoked scope never holds again; one first named here is born revoked.
 */
export type HostComputerRevokeScopesParams = { scopes: Array<bigint>, };

/**
 * Result of `host/computer/revokeScopes`: how many scopes it revoked, and the desktop's report of each. An answer without `reports`
 * (an older desktop) states no scope's closure: the core reads it as unconfirmed.
 */
export type HostComputerRevokeScopesResult = { revoked: number, reports?: Array<HostComputerScopeReport> | null, };

export type HostComputerScopeAdmission = "closed" | "unconfirmed";

export type HostComputerScopeCleanup = "pending" | "complete" | "unconfirmed";

/**
 * The desktop's acknowledgement of one revoked scope (the same shape as the native helper's report line).
 */
export type HostComputerScopeReport = { scope: bigint,
/**
 * The scope's report revision at the desktop: 1 for its first revocation's report, one more at each change after it. The
 * core applies a report only when its revision is newer than the one it holds (absent from an older desktop: 0).
 */
revision: bigint,
/**
 * Whether the desktop's context of the scope refuses every effect from now on.
 */
admission: HostComputerScopeAdmission,
/**
 * Calls handed over under the scope and unfinished at its first closure: a diagnostic, not a promise.
 */
unfinished_at_closure: bigint,
/**
 * Those still unfinished at this answer.
 */
unfinished: bigint, cleanup: HostComputerScopeCleanup,
/**
 * Executors below the desktop whose closure is not known yet.
 */
unknown_executors?: Array<string>, };

/**
 * Params of `host/computer/scopeReport` (desktop -> core notification): a revoked scope's report changed after the answer to
 * `host/computer/revokeScopes` (its snapshot): an ordinary release or a compensation returned, an executor ended.
 */
export type HostComputerScopeReportParams = { report: HostComputerScopeReport, };

/**
 * A window to capture, named as the helper names windows (`hwnd:0x..`, `cg:<n>`, `x11:0x..`).
 */
export type HostComputerWindowTarget = { windowId: string, };

/**
 * Result of `host/capture/fileSnapshot`: the picture of the file.
 */
export type HostFileSnapshot = {
/**
 * `data:image/png;base64,…` or `data:image/jpeg;base64,…`.
 */
dataUrl: string, mtimeMs: number, size: number, };

/**
 * Params of `host/capture/fileSnapshot` (core → host). The core has already confined the path.
 */
export type HostFileSnapshotParams = { root: string, rel: string, grant?: boolean, };

/**
 * Params of `host/files/trashItem` (core → host): the absolute path the core has already confined.
 */
export type HostFilesTrashItemParams = { path: string, };

/**
 * Params of `host/humanOnly/begin`: the desktop holds Computer Use for one human-only dialog (`withHumanOnlyApproval`); `label` names what for in the refusal, empty names nothing.
 */
export type HostHumanOnlyBeginParams = { label: string, };

/**
 * Result of `host/humanOnly/begin`, answered once the Computer Use operations already running ended; `holdId` ends the hold.
 */
export type HostHumanOnlyBeginResult = { holdId: string, };

/**
 * Params of `host/humanOnly/end`: the dialog of hold `holdId` closed.
 */
export type HostHumanOnlyEndParams = { holdId: string, };

/**
 * Per-install desktop host id claimed with `host/claim`.
 */
export type HostId = string;

export type HostNotificationClickedParams = { threadId: ThreadId,
/**
 * The server connection the clicked notification was for.
 */
connectionId?: string, };

/**
 * `host/notification/close`: closes the notification of one approval or question (`waitId`) that was answered or withdrawn, or
 * without one every toast still showing for a server's connection (its notifier ended), so a toast cannot be clicked after what
 * it is about is gone.
 */
export type HostNotificationCloseParams = {
/**
 * The server connection the notification is for; none for this PC's own.
 */
connectionId?: string, waitId?: string, };

export type HostNotificationShowParams = { title: string, body: string, threadId?: ThreadId, sound?: string, volume?: number,
/**
 * The server connection the notification is for (a server's notifier), so a click focuses that server's window.
 */
connectionId?: string,
/**
 * The server's name, shown as the notification's source.
 */
label?: string,
/**
 * The approval or question the notification tells of: `host/notification/close` names it once nothing waits any more.
 */
waitId?: string, };

/**
 * Result of `host/notification/status` (Node's host method `notificationStatus`).
 */
export type HostNotificationStatus = {
/**
 * Whether this PC can show OS notifications (`Notification.isSupported()`).
 */
supported: boolean,
/**
 * The OS's system idle time in seconds (`powerMonitor.getSystemIdleTime()`: input anywhere
 * on the PC counts); `null` when the host cannot tell, which the caller treats as not
 * active. The caller judges it against its own window (Node: 180 s).
 */
idleSeconds: number | null, };

/**
 * Params of `host/notification/status` (core → host): none.
 */
export type HostNotificationStatusParams = Record<string, never>;

export type HostPowerParams = { event: PowerEvent, };

/**
 * SSH server core the local core bridges phone connections to (R25).
 */
export type HostRemoteTargetSetParams = {
/**
 * `ws://127.0.0.1:<port>/rpc` of the tunnel; absent = the local core.
 */
endpoint?: string, token?: string, };

/**
 * Publishes desktop-owned state into section `hostState`: `{key, value}`, the value's shape
 * picked by the key.
 */
export type HostStateSetParams = { "key": "browserTabs", "value": JsonValue } | { "key": "browserImport", "value": JsonValue } | { "key": "browserDialogApprovalSessions", "value": Array<string> } | { "key": "loginTakeover", "value": JsonValue } | { "key": "visualize", "value": VisualizeHostValue } | { "key": "displayPreferences", "value": JsonValue } | { "key": "windowFocus", "value": WindowFocusValue };

export type HostSystemProxyResolveParams = { url: string, };

export type HostSystemProxyResolveResponse = {
/**
 * Chromium proxy rules for the URL (`DIRECT`, `PROXY host:port`, …).
 */
rules: string, };

/**
 * Params of `host/update/command` (core → host).
 */
export type HostUpdateCommandParams = { action: UpdaterAction,
/**
 * Node's `updaterInstall` argument `args[0]`: the user confirmed the install.
 */
confirmed?: boolean, };

/**
 * Today's `DesktopUpdaterState`.
 */
export type HostUpdateReportParams = { state: JsonValue, };

/**
 * Params of `host/visualize/command` (core → host): the loopback bridge's request body.
 * The result is the service's object (`{text, tabs?, path?, …}`), `null` when it returns nothing
 * (`visualizeCommand`: `(await visualize.command(…)) ?? null`).
 */
export type HostVisualizeCommandParams = { sessionId: string, cwd: string, action: VisualizeAction, input?: JsonValue,
/**
 * An `open`'s tool call id; the desktop keeps it with the tab it reveals so the turn's end names opens whose tab is gone.
 */
callId?: string, };

/**
 * `host/window/close`.
 */
export type HostWindowCloseParams = { connectionId: string, };

/**
 * `host/window/closed`, host to core: a window the core asked for is gone; `byUser` unless the app is quitting.
 */
export type HostWindowClosedParams = { connectionId: string, byUser: boolean, windowToken?: string, };

/**
 * `host/window/focus`; `connectionId` `local` is the main window.
 */
export type HostWindowFocusParams = { connectionId: string, sessionId?: string, };

export type HostWindowKind = "ssh";

/**
 * `host/window/open`: opens (or focuses) the window of a server.
 */
export type HostWindowOpenParams = { connectionId: string, kind: HostWindowKind, name: string, windowToken?: string, };

export type HostWindowOpenResult = { opened: boolean, created?: boolean, };

export type HumanGateResponse = "approve" | "deny" | "edit-and-approve" | "provide-secret" | "skip" | "done" | "instead";

/**
 * Byte-free image metadata of a user row (`images`): its chip.
 */
export type ImageChip = { id?: ImageChipId, name: string, mimeType: string, bytes: number, attachmentRef?: string, };

/**
 * `id` of an image chip: the paste number or a string id.
 */
export type ImageChipId = bigint | string;

/**
 * What the person chose for a refused image: every choice is local (no model is called and no history record is changed), and
 * each can be undone.
 */
export type ImageRecoveryAction = { "type": "state" } | { "type": "continueWithout", images: Array<ImageRecoveryTarget>, } | { "type": "replace", image: ImageRecoveryTarget, data: string, name: string, } | { "type": "undo", images: Array<ImageRecoveryTarget>, } | { "type": "newBranchWithoutContext" } | { "type": "undoNewBranch" } | { "type": "recheckHistory" };

/**
 * One image of a conversation, by the message it sits in and its position there (the ids a refusal names it by).
 */
export type ImageRecoveryTarget = { messageId: string, part: number, };

/**
 * The stored original of one restored `[Image: …]` line (`imageRefs`); an
 * image without a stored original has no `ref`, so later images keep their slot.
 */
export type ImageRef = { line: string, ref?: string, };

/**
 * Params of `import/cancelConversationImport`.
 */
export type ImportCancelConversationImportParams = { opId: OpId, threadId?: ThreadId, params: JsonValue, };

/**
 * Params of `import/getConversationImportJobs`.
 */
export type ImportGetConversationImportJobsParams = { threadId?: ThreadId, params?: JsonValue, };

/**
 * Params of `import/listImportableConversations`.
 */
export type ImportListImportableConversationsParams = { threadId?: ThreadId, params: JsonValue, };

/**
 * The job snapshot exactly as `import/getConversationImportJobs` lists it (`jobId`, `seq`, `state`, `processed`, ...).
 */
export type ImportProgressUpdatedParams = { job: JsonValue, };

/**
 * Params of `import/registerConversationImportFile`.
 */
export type ImportRegisterConversationImportFileParams = { opId: OpId, threadId?: ThreadId, params: JsonValue, };

/**
 * Params of `import/startConversationImport`.
 */
export type ImportStartConversationImportParams = { opId: OpId, threadId?: ThreadId, params: JsonValue, };

/**
 * One tool of an imported run: its name and how many times it ran.
 */
export type ImportedTool = { name: string, count: number, };

/**
 * A run of tool use inside an imported assistant message's text. `start`/`end` locate the
 * run's canonical line (`[ran tools: shell ×6, Read ×2]`) in `text` as UTF-16 code-unit
 * offsets, Node's string indices; the client keeps a run only where the text still holds
 * that line, and draws the text around the runs as assistant rows. The calls' results were
 * never imported.
 */
export type ImportedToolRun = { start: number, end: number, tools: Array<ImportedTool>, };

export type InitializeCapabilities = {
/**
 * Exact notification methods suppressed for this connection.
 */
optOutNotificationMethods?: Array<string>, experimentalApi?: boolean,
/**
 * Receive every pending approval request even without a thread subscription (P §8.3).
 */
approvalsInbox?: boolean, host?: HostCapabilities,
/**
 * Executes `model/proxy/execute` with this machine's accounts (DS §12.4).
 */
modelProxy?: boolean,
/**
 * Folds a feed frame that stands for a run of positions (`feed.from`): the writer may coalesce a thread's text appends for this
 * connection (Node's phone mailbox, `remote-streaming-mailbox.ts`). A client without it gets every frame.
 */
feedRanges?: boolean,
/**
 * Folds a section update that tells a list's changed rows (`patch`) on the value it holds. A client without it gets every
 * value whole.
 */
sectionPatches?: boolean,
/**
 * Opens a page for the person looking at it: answers a `setup/hostRequest` with `open`. A client without it is never sent
 * one.
 */
openPages?: boolean,
/**
 * What this connection shows of a tool's output (a phone). The core sends the rows of `thread/snapshot`, `thread/window/changed`,
 * `thread/transcript/changed` and the feed's item events with each tool output already cut to it, and says on the row how long
 * the output was (`meta.ext.remoteOutputTruncated`); `thread/items/read` answers the item whole. Absent: every row whole.
 */
toolOutput?: ToolOutputDisplay, };

export type InitializeParams = { clientInfo: ClientInfo, capabilities?: InitializeCapabilities, };

export type InitializeResponse = {
/**
 * Set once per core start, before any connection is served.
 * Absent from a core that predates it; read that as `ok`.
 */
defaultsSeparation?: DefaultsSeparation, userAgent: string, platformFamily: string, platformOs: string, serverVersion: string, serverBuild: string,
/**
 * Changes on every core start; a different value means every held epoch is stale.
 */
serverInstanceId: string, coreState: CoreState, limits: Limits, capabilities: ServerCapabilities, connection: ConnectionInfo, };

/**
 * One step of `host/browser/input/batch`, by `op`.
 */
export type InputStep = { "op": "type" } & BrowserTypeStep | { "op": "insertText" } & BrowserInsertTextStep | { "op": "press" } & BrowserPressStep | { "op": "pointer" } & BrowserPointerStep;

/**
 * A module with a separate install step (`office`, `tidy`, `visualize`, `media`).
 */
export type InstallableModule = { enabled: boolean, installed: boolean, };

export type InstructionFilesMode = "all" | "agents" | "claude" | "off";

/**
 * Params of `instructions/deleteModelRule`.
 */
export type InstructionsDeleteModelRuleParams = { opId: OpId, threadId?: ThreadId, id: string, expectedRevision?: string, };

/**
 * Params of `instructions/deleteProjectInstruction`.
 */
export type InstructionsDeleteProjectInstructionParams = { opId: OpId, threadId?: ThreadId, id: string, expectedRevision?: string, };

/**
 * Params of `instructions/deleteSystemRule`.
 */
export type InstructionsDeleteSystemRuleParams = { opId: OpId, threadId?: ThreadId, id: string,
/**
 * The rule's `revision` as last listed: a rule changed or recreated since is not deleted.
 */
expectedRevision?: string, };

/**
 * Params of `instructions/getHarnessMeta`.
 */
export type InstructionsGetHarnessMetaParams = { threadId?: ThreadId, };

/**
 * Params of `instructions/getInstructionFile`.
 */
export type InstructionsGetInstructionFileParams = { threadId?: ThreadId, group: string, id: string, };

/**
 * Patch payload for `instructions/saveHarnessMeta`.
 */
export type InstructionsHarnessMetaPatch = { disabledBlocks?: Array<string>, order?: { [key in string]?: Array<string> }, disabledTools?: Array<string>,
/**
 * The whole per-class map (`lead`, `bot`, `agent`, `readonlyAgent`), replacing the stored one; other keys are dropped.
 */
classDisabledTools?: { [key in string]?: Array<string> },
/**
 * The whole per-class map of tool loading overrides (tool id to `eager` or `deferred`), replacing the stored one; unknown classes and entries equal to the default are dropped.
 */
classToolLoading?: { [key in string]?: { [key in string]?: InstructionsHarnessToolLoading } }, };

/**
 * Options payload for `instructions/previewHarness`.
 */
export type InstructionsHarnessPreviewOptions = { role?: string, model?: string, provider?: string, projectId?: string, };

/**
 * How a tool is offered to a new session: its full definition from the first request, or listed and loaded on request.
 */
export type InstructionsHarnessToolLoading = "eager" | "deferred";

/**
 * Params of `instructions/listHarnessTools`.
 */
export type InstructionsListHarnessToolsParams = { threadId?: ThreadId, };

/**
 * Params of `instructions/listInstructionFiles`.
 */
export type InstructionsListInstructionFilesParams = { threadId?: ThreadId, group?: string, };

/**
 * Input payload for `instructions/saveModelRule`.
 */
export type InstructionsModelRuleInput = { id: string, label?: string, provider?: Array<string>, model?: Array<string>, language?: Array<string>, role?: Array<string>, body: string, expectedRevision?: string, };

/**
 * Params of `instructions/previewHarness`.
 */
export type InstructionsPreviewHarnessParams = { threadId?: ThreadId, options?: InstructionsHarnessPreviewOptions, };

/**
 * Params of `instructions/previewModelRuleMatches`: the tags of a model rule being edited, each list empty for "any".
 */
export type InstructionsPreviewModelRuleMatchesParams = { threadId?: ThreadId, provider: Array<string>,
/**
 * Exact ids, `family*` / `prefix*` patterns, or raw ids with `:`.
 */
model: Array<string>,
/**
 * `lead`, `mixy`, `bot`, `agent`.
 */
role: Array<string>, language: Array<string>, };

/**
 * Result of `instructions/previewModelRuleMatches`.
 */
export type InstructionsPreviewModelRuleMatchesResult = { routes: Array<ModelRuleMatchedRoute>, count: number, staleProviders: Array<string>, staleModels: Array<string>, };

/**
 * Input payload for `instructions/saveProjectInstruction`.
 */
export type InstructionsProjectInstructionInput = { id: string, label?: string, projectPath?: string, body: string, expectedRevision?: string, };

/**
 * Params of `instructions/resetHarnessCategory`.
 */
export type InstructionsResetHarnessCategoryParams = { opId: OpId, threadId?: ThreadId, category: string, };

/**
 * Params of `instructions/resetInstructionFile`.
 */
export type InstructionsResetInstructionFileParams = { opId: OpId, threadId?: ThreadId, group: string, id: string, expectedRevision?: JsonValue, };

/**
 * Params of `instructions/saveHarnessMeta`.
 */
export type InstructionsSaveHarnessMetaParams = { opId: OpId, threadId?: ThreadId, input: InstructionsHarnessMetaPatch, };

/**
 * Params of `instructions/saveInstructionFile`.
 */
export type InstructionsSaveInstructionFileParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `instructions/saveModelRule`.
 */
export type InstructionsSaveModelRuleParams = { opId: OpId, threadId?: ThreadId, input: InstructionsModelRuleInput, };

/**
 * Params of `instructions/saveProjectInstruction`.
 */
export type InstructionsSaveProjectInstructionParams = { opId: OpId, threadId?: ThreadId, input: InstructionsProjectInstructionInput, };

/**
 * Params of `instructions/saveSystemRule`.
 */
export type InstructionsSaveSystemRuleParams = { opId: OpId, threadId?: ThreadId, input: InstructionsSystemRuleInput, };

/**
 * Params of `instructions/setInstructionFiles`.
 */
export type InstructionsSetInstructionFilesParams = { opId: OpId, threadId?: ThreadId, mode: string, };

/**
 * Input payload for `instructions/saveSystemRule`: without `id`, a new custom system rule placed last in the
 * system-rule order; with `id`, an edit of that custom rule.
 */
export type InstructionsSystemRuleInput = { id?: string, label: string, body: string, expectedRevision?: string, };

/**
 * One intercept rule (`browser/intercept.ts` `BrowserInterceptRule`); `id` and `hits` are the host's, absent on an `add`.
 */
export type InterceptRule = { id?: string, pattern: string, resourceTypes: Array<string>, abort: boolean, body: string, hits?: number, };

/**
 * Deltas are hints; `item/completed` is authoritative.
 */
export type ItemDeltaParams = { threadId: ThreadId, turnId: TurnId, itemId: ItemId, delta: string,
/**
 * Reasoning summary part index.
 */
index?: number, };

/**
 * A transcript item; assigned when the item starts and never reused.
 */
export type ItemId = string;

/**
 * Attributes shared by every item (today's `DesktopTranscriptItem` common fields).
 */
export type ItemMeta = { turnId?: TurnId, at?: number, status?: ItemStatus, label?: string, detail?: string,
/**
 * Human-readable model label.
 */
model?: string,
/**
 * Actual route id.
 */
modelId?: string, provider?: string, agent?: string,
/**
 * The stable message id of the row's message (`meta.transcript.messageId`):
 * what a compaction's dropped-message ids and a room line's `room.id` name.
 */
messageId?: string,
/**
 * Delivered into the thread outside any turn (agent-home delivery).
 */
posted?: boolean,
/**
 * Remaining row attributes of today's transcript row.
 */
ext: { [key in string]?: JsonValue }, };

export type ItemNotificationParams = { threadId: ThreadId, turnId: TurnId, item: ThreadItem,
/**
 * A group room log's view as it stands once this row has landed: the row and the room's activity are one revision, so a
 * client folds both before it tells anyone (the view is never sent separately from the row it landed with).
 *
 * Absent: the view is unchanged. `null`: the room shows no activity now (the clear travels with its row).
 */
roomView?: ThreadRoomView | null,
/**
 * On the first `item/completed` of a stored record: the streamed texts the record took that it tells no row of
 * ([`TranscriptUnit::texts`]).
 */
texts?: Array<ItemId>, };

export type ItemStatus = "inProgress" | "completed" | "failed" | "declined" | "interrupted";

/**
 * Opaque cursor, or an item anchor (today's `before`/`after` row reads).
 */
export type ItemsCursor = string | {
/**
 * Always `item`.
 */
type: string, itemId: ItemId, };

export type JsonRpcError = { error: JsonRpcErrorBody, id: RequestId, };

/**
 * `data` is always `{"reason": "<camelCase>", …typed fields}` (`ErrorData`);
 * clients branch on `code` + `data.reason` only and never parse `message`.
 */
export type JsonRpcErrorBody = { code: number, data?: JsonValue, message: string, };

/**
 * Any message that can be decoded off the wire or encoded onto it.
 */
export type JsonRpcMessage = JsonRpcRequest | JsonRpcNotification | JsonRpcResponse | JsonRpcError;

export type JsonRpcNotification = { method: string, params?: JsonValue,
/**
 * Emission time of a server notification (a flattened field).
 */
emittedAtMs?: number,
/**
 * Present on every notification that belongs to a feed; absent on
 * connection-scoped notifications and client notifications.
 */
feed?: FeedStamp, };

export type JsonRpcRequest = { id: RequestId, method: string, params?: JsonValue, trace?: W3cTraceContext, };

export type JsonRpcResponse = { id: RequestId, result: JsonValue, };

export type JsonValue = number | string | boolean | Array<JsonValue> | { [key in string]?: JsonValue } | null;

export type Limits = { maxInboundFrameBytes: number,
/**
 * Host role only (X17): raw BGRA bound of the pinned live-view size.
 */
maxMediaFrameBytes: number,
/**
 * `INLINE_MAX`.
 */
maxItemFieldBytes: number,
/**
 * Outbound non-snapshot frame bound.
 */
maxFrameBytes: number, queueBytes: number, controlReserveBytes: number, eventBudgetBytes: number,
/**
 * The ordered class's event room (events never dropped, P §6.5), apart from `queueBytes`:
 * one event of any size enters an empty room; behind it, events queue while the queued bytes
 * stay within this bound, and the connection closes 4000 when the peer has not drained them.
 */
orderedQueueBytes: number, maxSnapshotBytes: number, ringBytes: number, appRingBytes: number,
/**
 * Terminal feed replay ring, in characters (`REPLAY_BUFFER_LIMIT`).
 */
terminalRingChars: number, maxBlobPageBytes: number,
/**
 * Raw `blob/put` chunk bound, so the frame stays under `maxInboundFrameBytes` after base64.
 */
maxBlobPutChunkBytes: number,
/**
 * How much base64 payload of `transfer/writeChunk` and `blob/put` requests a sender may have sent and not yet had answered,
 * across every upload on one connection (`4 * ceil(rawChunkLength / 3)` per request; JSON, WebSocket and SSH overhead are not
 * counted, the frame bound covers the request's envelope). A core that states it also applies one upload's chunks (one
 * `transferId`, one blob `digest`) in the order they arrive, so a sender may pipeline them. The raw chunk of an upload is `maxBlobPutChunkBytes`. Interactive
 * calls never take part in this window.
 */
maxUploadInFlightBytes: number, maxConnections: number, heartbeatTickMs: number, maxProcesses: number,
/**
 * Per-terminal input buffer before socket reads pause (P §7.3).
 */
terminalInputBufferBytes: number, };

/**
 * What `host/browser/liveControl` carries to the viewed page.
 */
export type LiveControlKind = "resize" | "videoLimit";

export type LocalDisk = { availableBytes: number | null, };

/**
 * Machine-readable reason why local Git features are unavailable.
 */
export type LocalGitUnavailableCode = "notFound" | "envDisabled";

/**
 * One GPU. An Apple GPU reports its name and shared memory only.
 */
export type LocalGpu = { index?: number, uuid?: string, vendor: GpuVendor, name: string, memoryBytes: number, freeMemoryBytes?: number, };

export type LocalHardware = { platform: string, arch: string, gpu: LocalGpu | null, gpus: Array<LocalGpu>, supported: boolean,
/**
 * Detection still running.
 */
checking: boolean,
/**
 * Epoch ms of the last completed detection.
 */
checkedAt: number | null, error: string | null, };

/**
 * The model's latest request. A `running` one carries `queueWaitMs` only.
 */
export type LocalInference = { "state": "running", queueWaitMs: number, } | { "state": "complete" } & LocalInferenceEnd | { "state": "failed" } & LocalInferenceEnd;

/**
 * An ended request: every member is present, `null` when the request did not measure it.
 */
export type LocalInferenceEnd = {
/**
 * ISO time the request ended.
 */
at: string, queueWaitMs: number, durationMs: number, firstResponseMs: number | null, outputTokens: number | null, inputTokens: number | null, tokensPerSecond: number | null, error: string | null, };

/**
 * Why an installation failed, where a surface words it itself.
 */
export type LocalInstallErrorCode = "LOCAL_PROVIDER_DISK_CRITICAL";

export type LocalInstallKind = "pinned_install" | "pin_migration" | "user_update";

export type LocalInstallPhase = "runtime" | "model";

export type LocalInstallState = "running" | "failed" | "paused" | "complete";

/**
 * A live installation job, or a paused partial download found on disk (no `jobId`).
 */
export type LocalInstallation = { jobId?: string, phase: LocalInstallPhase, kind?: LocalInstallKind, modelId?: string | null, state: LocalInstallState,
/**
 * `preparing`, `verifying`, `paused`, `complete`, or a download stage.
 */
stage: string,
/**
 * `null` while unknown.
 */
percent: number | null, updatedAt?: number, error?: string | null, errorCode?: LocalInstallErrorCode, freeBytes?: number,
/**
 * Paused partial downloads only.
 */
receivedBytes?: number, totalBytes?: number, };

/**
 * One catalog model (Node's `publicModel`).
 */
export type LocalModel = { id: string, name: string, description: string, sizeBytes: number, remainingDownloadBytes: number, estimatedVramBytes: number, minimumVramBytes: number,
/**
 * The user's context size; `null` runs the default.
 */
configuredContextWindow: number | null, defaultContextWindow: number, minContextWindow: number, maxContextWindow: number, contextWindow: number, runtimeContextWindow: number, supportsFunctionCalling?: boolean, supportsReasoning?: boolean, supportsImages: boolean, supportsReasoningSettings: boolean, architecture?: string, compatibility: string, revision?: string, capabilities?: LocalModelCapabilities, loadTimeMs?: number | null, inference?: LocalInference, verification?: LocalVerification, license: string, source: string, recommended: boolean,
/**
 * The GPU has the model's minimum VRAM.
 */
compatible: boolean,
/**
 * The weights file is complete.
 */
installed: boolean,
/**
 * Some file exists, complete or partial.
 */
present: boolean, };

/**
 * What the running server reported when a model loaded.
 */
export type LocalModelCapabilities = {
/**
 * Tool support: `null` when the template does not say.
 */
tools: boolean | null, images: boolean, audio: boolean, video: boolean, reasoningSettings: boolean, };

/**
 * Params of `localProvider/cancelLocalProviderInstallation`.
 */
export type LocalProviderCancelLocalProviderInstallationParams = { opId: OpId, threadId?: ThreadId, jobId: string, };

/**
 * Params of `localProvider/checkLocalProviderRuntimeUpdate`.
 */
export type LocalProviderCheckLocalProviderRuntimeUpdateParams = { threadId?: ThreadId, };

/**
 * Params of `localProvider/deleteLocalProviderModel`.
 */
export type LocalProviderDeleteLocalProviderModelParams = { opId: OpId, threadId?: ThreadId, confirmationToken: string, };

/**
 * Params of `localProvider/discardLocalProviderInstallation`.
 */
export type LocalProviderDiscardLocalProviderInstallationParams = { opId: OpId, threadId?: ThreadId, phase: string, modelId?: string, };

/**
 * Params of `localProvider/getLocalProviderModelDetails`.
 */
export type LocalProviderGetLocalProviderModelDetailsParams = { threadId?: ThreadId, modelId: string, };

/**
 * Params of `localProvider/inspectHuggingFaceModel`.
 */
export type LocalProviderInspectHuggingFaceModelParams = { threadId?: ThreadId, options: JsonValue, };

/**
 * Params of `localProvider/installLocalProviderModel`.
 */
export type LocalProviderInstallLocalProviderModelParams = { opId: OpId, threadId?: ThreadId, modelId: string, };

/**
 * Params of `localProvider/installLocalProviderRuntimeUpdate`.
 */
export type LocalProviderInstallLocalProviderRuntimeUpdateParams = { opId: OpId, threadId?: ThreadId, };

/**
 * The `localProvider` module: catalog status, server and queue status, installations and the
 * switches, flattened as Node merges them.
 */
export type LocalProviderModule = { platformSupported: boolean, available: boolean, runtime: LocalRuntime, hardware: LocalHardware, disk: LocalDisk, models: Array<LocalModel>, recommendation: LocalModel | null, running: boolean, starting: boolean, activeModel: string | null, gpu: LocalGpu | null, loadTimeMs: number | null, lastExit: LocalServerExit | null, lastError: string | null, activeRequests: number, queuedRequests: number, idleTtlSeconds: number,
/**
 * Epoch ms the idle server unloads, while armed.
 */
idleDeadline: number | null, lastUnloadError: string | null, installations: Array<LocalInstallation>,
/**
 * The last installation command's failure, until the next command.
 */
installationCommandError: string | null, enabled: boolean,
/**
 * The runtime is installed and the module is installed.
 */
installed: boolean, };

/**
 * Params of `localProvider/registerHuggingFaceModel`.
 */
export type LocalProviderRegisterHuggingFaceModelParams = { opId: OpId, threadId?: ThreadId, previewId: string, licenseAccepted: boolean, };

/**
 * Params of `localProvider/revertLocalProviderRuntime`.
 */
export type LocalProviderRevertLocalProviderRuntimeParams = { opId: OpId, threadId?: ThreadId, };

/**
 * Params of `localProvider/searchLocalProviderModels`.
 */
export type LocalProviderSearchLocalProviderModelsParams = { threadId?: ThreadId, query: string, };

/**
 * Params of `localProvider/setLocalProviderContext`.
 */
export type LocalProviderSetLocalProviderContextParams = { opId: OpId, threadId?: ThreadId, modelId: string,
/**
 * `null` is the automatic context size (the old main process accepted it: boundary/validate/capability_settings.rs
 * refuses only a size below 16384; boundary/validate/capability.rs still requires the field to be present).
 */
tokens: number | null, };

/**
 * Params of `localProvider/setLocalProviderIdleTtl`.
 */
export type LocalProviderSetLocalProviderIdleTtlParams = { opId: OpId, threadId?: ThreadId, seconds: number, };

/**
 * Params of `localProvider/startLocalProviderInstallation`.
 */
export type LocalProviderStartLocalProviderInstallationParams = { opId: OpId, threadId?: ThreadId, phase: string, modelId?: string, };

/**
 * Params of `localProvider/startLocalProviderModelMaintenance`.
 */
export type LocalProviderStartLocalProviderModelMaintenanceParams = { opId: OpId, threadId?: ThreadId, modelId: string, operation: string, };

export type LocalRuntime = { installed: boolean, version: string, pinnedVersion?: string, appliedPin?: string | null, release?: string | null, previousVersion?: string | null, canRevert?: boolean, downloadBytes: number, source: string, license: string,
/**
 * Empty on an unsupported platform.
 */
backend: string, update?: LocalRuntimeUpdate, };

export type LocalRuntimeUpdate = { state: LocalRuntimeUpdateState, checkedAt: number | null, available: boolean, latestVersion: string | null, latestRelease: string | null, downloadBytes: number | null, totalBytes: number | null, reusedAssets: Array<string>, lastError: LocalRuntimeUpdateError | null, };

export type LocalRuntimeUpdateError = { code: LocalRuntimeUpdateErrorCode, operation: LocalRuntimeUpdateOperation, detail: string, };

/**
 * Closed set of Local Provider runtime update/revert error codes.
 */
export type LocalRuntimeUpdateErrorCode = "no_asset_for_platform" | "hash_mismatch" | "extract_failed" | "smoke_check_failed" | "download_failed" | "busy" | "nothing_to_revert";

/**
 * Closed set of runtime update lifecycle operations that can settle `LocalRuntimeUpdateError`.
 */
export type LocalRuntimeUpdateOperation = "check" | "install" | "update" | "pin_migration" | "revert";

export type LocalRuntimeUpdateState = "idle" | "checking" | "available" | "up_to_date" | "updating" | "failed";

/**
 * How the last server process ended.
 */
export type LocalServerExit = {
/**
 * ISO time.
 */
at: string, modelId: string, exitCode: number | null, signal: string | null,
/**
 * The stop was asked for.
 */
expected: boolean,
/**
 * Redacted tail of the server log.
 */
log: string, };

/**
 * The last integrity check of the model file.
 */
export type LocalVerification = { valid: boolean, sizeBytes: number, sha256: string,
/**
 * ISO time of the check.
 */
at: string, };

/**
 * A login flow (GitHub CLI, provider OAuth, MCP OAuth).
 */
export type LoginFlowId = string;

export type LoginUpdatedParams = { flowId: LoginFlowId,
/**
 * Device code, verification URL, `waiting|done|failed`, error.
 */
state: JsonValue, };

/**
 * Params of `lsp/document`.
 */
export type LspDocumentParams = { projectPath: string, root: string, document: JsonValue, };

/**
 * Params of `lsp/request`.
 */
export type LspRequestParams = { opId: OpId, projectPath: string, root: string, request: JsonValue, };

/**
 * Params of `lsp/subscribe` and `lsp/unsubscribe`.
 */
export type LspSubscribeParams = {
/**
 * The project root; the feed is `lsp:<root>`.
 */
root: string, };

/**
 * A body that is inline when its encoding is ≤ `INLINE_MAX`, else a blob reference.
 */
export type MaybeBlob<T> = BlobRef | T;

/**
 * Params of `mcp/addMcpServer`.
 */
export type McpAddMcpServerParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `mcp/beginMcpOAuthLogin`.
 */
export type McpBeginMcpOAuthLoginParams = { opId: OpId, threadId?: ThreadId, name: string, options?: JsonValue, };

/**
 * Params of `mcp/cancelMcpOAuthLogin`.
 */
export type McpCancelMcpOAuthLoginParams = { opId: OpId, threadId?: ThreadId, flowId: LoginFlowId, };

/**
 * Params of `mcp/completeMcpOAuthLogin`.
 */
export type McpCompleteMcpOAuthLoginParams = { opId: OpId, threadId?: ThreadId, flowId: LoginFlowId, callbackUrl: string, };

/**
 * Params of `mcp/enablePluginMcp`.
 */
export type McpEnablePluginMcpParams = { opId: OpId, threadId?: ThreadId, plugin: JsonValue, };

/**
 * Params of `mcp/getMcpOAuthLoginStatus`.
 */
export type McpGetMcpOAuthLoginStatusParams = { threadId?: ThreadId, flowId: LoginFlowId, options?: JsonValue, };

/**
 * Params of `mcp/getMcpServerConfig`.
 */
export type McpGetMcpServerConfigParams = { threadId?: ThreadId, name: string, };

/**
 * Params of `mcp/mcpStatus`.
 */
export type McpMcpStatusParams = { threadId?: ThreadId, };

/**
 * Params of `mcp/probeMcpServerAuth`.
 */
export type McpProbeMcpServerAuthParams = { opId: OpId, threadId?: ThreadId, cfg: JsonValue, };

/**
 * Params of `mcp/reconnectMcp`.
 */
export type McpReconnectMcpParams = { opId: OpId, threadId?: ThreadId, name?: string, };

/**
 * Params of `mcp/removeMcpServer`.
 */
export type McpRemoveMcpServerParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `mcp/saveMcpServer`.
 */
export type McpSaveMcpServerParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `mcp/setMcpServerEnabled`.
 */
export type McpSetMcpServerEnabledParams = { opId: OpId, threadId?: ThreadId, name: string, enabled: boolean, };

/**
 * Params of `mcp/signOutMcpServer`.
 */
export type McpSignOutMcpServerParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `media/cacheMediaThumbnail`.
 */
export type MediaCacheMediaThumbnailParams = { opId: OpId, threadId?: ThreadId, id: string, input: JsonValue, };

/**
 * Params of `media/cancelMediaJob`.
 */
export type MediaCancelMediaJobParams = { opId: OpId, threadId?: ThreadId, id: string, };

/**
 * Params of `media/createMediaBoard`.
 */
export type MediaCreateMediaBoardParams = { opId: OpId, threadId?: ThreadId, name: string, };

/**
 * Params of `media/deleteMediaAsset`.
 */
export type MediaDeleteMediaAssetParams = { opId: OpId, threadId?: ThreadId, id: string, };

/**
 * Params of `media/deleteMediaAssets`.
 */
export type MediaDeleteMediaAssetsParams = { opId: OpId, threadId?: ThreadId, filter: JsonValue, };

/**
 * Params of `media/deleteMediaBoard`.
 */
export type MediaDeleteMediaBoardParams = { opId: OpId, threadId?: ThreadId, id: string, };

export type MediaFormat = "jpeg";

export type MediaFrameHeader = { purpose: MediaPurpose, flags: number,
/**
 * Stream id assigned by `host/browser/viewFrames`.
 */
streamId: number, width: number, height: number, format: MediaFormat, };

/**
 * Params of `media/getDreaminaConnector`.
 */
export type MediaGetDreaminaConnectorParams = { threadId?: ThreadId, };

/**
 * Params of `media/getMediaDefault`.
 */
export type MediaGetMediaDefaultParams = { threadId?: ThreadId, kind: string, };

/**
 * Params of `media/getMediaJob`.
 */
export type MediaGetMediaJobParams = { threadId?: ThreadId, id: string, };

/**
 * Params of `media/getMediaPins`.
 */
export type MediaGetMediaPinsParams = { threadId?: ThreadId, };

/**
 * Params of `media/getMediaPrice`.
 */
export type MediaGetMediaPriceParams = { threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `media/listMediaAssets`.
 */
export type MediaListMediaAssetsParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `media/listMediaBoards`.
 */
export type MediaListMediaBoardsParams = { threadId?: ThreadId, };

/**
 * Params of `media/listMediaLanes`.
 */
export type MediaListMediaLanesParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `media/openMediaAsset`.
 */
export type MediaOpenMediaAssetParams = { opId: OpId, threadId?: ThreadId, id: string, };

/**
 * Params of `media/openMediaFolder`.
 */
export type MediaOpenMediaFolderParams = { opId: OpId, threadId?: ThreadId, id?: string, };

export type MediaPurpose = "browserView";

/**
 * Params of `media/readMediaAsset`.
 */
export type MediaReadMediaAssetParams = { threadId?: ThreadId, id: string, options?: JsonValue, };

/**
 * Params of `media/renameMediaBoard`.
 */
export type MediaRenameMediaBoardParams = { opId: OpId, threadId?: ThreadId, id: string, name: string, };

/**
 * Params of `media/resolveMediaFile`.
 */
export type MediaResolveMediaFileParams = { threadId?: ThreadId, id: string, options?: JsonValue, };

/**
 * Params of `media/setDreaminaConnector`.
 */
export type MediaSetDreaminaConnectorParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `media/setMediaAssetBoard`.
 */
export type MediaSetMediaAssetBoardParams = { opId: OpId, threadId?: ThreadId, ids: Array<string>, boardId: JsonValue, };

/**
 * Params of `media/setMediaDefault`.
 */
export type MediaSetMediaDefaultParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `media/setMediaPin`.
 */
export type MediaSetMediaPinParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `media/startMediaJob`.
 */
export type MediaStartMediaJobParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `memory/memoryControl`.
 */
export type MemoryMemoryControlParams = { opId: OpId, threadId?: ThreadId, args?: JsonValue, };

export type MemoryModule = { enabled: boolean, installed: boolean, info: EmbeddingInfo, semanticSearchSupported: boolean, };

/**
 * Params of `memory/recall`.
 */
export type MemoryRecallParams = { opId: OpId, threadId?: ThreadId, query: string, args?: JsonValue, };

/**
 * One attachment of a user message (`meta.transcript.attachments`, `normalizeMessageAttachments`).
 */
export type MessageAttachment = {
/**
 * The content hash (64 lowercase hex, no `sha256:` prefix) the attachment store keeps the bytes under.
 */
id: string,
/**
 * The same hash again: the key the store's census marks as referenced.
 */
attachmentRef: string, kind: AttachmentKind, name: string, mimeType: string, size: number, original?: AttachmentOriginal, };

/**
 * A bot's emoji reaction on a user message, one per bot, in the order left.
 */
export type MessageReaction = { agentId: string, emoji: string, at?: number, };

/**
 * What a stored user-role message is (Node's `meta.source`). Absent on `UserRowDetails` means
 * a typed prompt. Everything but a typed prompt, `Import`, `RoutineTrigger` and `Steering`
 * is runtime-written text: a client shows it as the notice or card it stands for and never
 * as the user's own words, and the core never sends such text as a plain prompt.
 */
export type MessageSource = "import" | "routine-trigger" | "steering" | "schedule-result" | "held-request" | "task-notification" | "compact-summary" | "compact-context" | "compact-active-turn-continuation" | "compact-execution-recovery" | "context-ack" | "skill-context" | "goal-continuation" | "goal-closeout" | "max-output-recovery" | "refusal-recovery" | "stream-cut-recovery" | "content-filter-recovery" | "turn-limit";

/**
 * Params of `migrate/profile/adopt`: the Electron profile directory (absolute, existing).
 */
export type MigrateProfileAdoptParams = { userData: string, };

/**
 * Result of `migrate/profile/adopt`: the generation reached and the profile files whose bytes now stand in the data dir.
 */
export type MigrateProfileAdopted = { generation: number, moved: Array<string>, };

/**
 * Result of `migrate/profile/status`.
 */
export type MigrateProfileStatus = {
/**
 * The generation of the profile move the data dir is at (1 until the second generation completed).
 */
generation: number,
/**
 * The profile directory the core has recorded (the journal's, else the migration's), if any.
 */
profile: string | null,
/**
 * A profile is recorded: a different one named later is refused.
 */
completedWithProfile: boolean, };

/**
 * Params of `migrate/profile/status`: none.
 */
export type MigrateProfileStatusParams = Record<string, never>;

/**
 * Params of `model/list`.
 */
export type ModelListParams = { force?: boolean, refresh?: boolean, quick?: boolean,
/**
 * Return the models with read completeness, including when there are no rows.
 */
withCatalogState?: boolean, };

/**
 * Server core → the connection running a `model/proxy/execute` request: the call was given up
 * (cancelled, abandoned); stop spending on it. The connection's answer is no longer read.
 */
export type ModelProxyCancelParams = { requestId: RequestId, };

/**
 * Electron → server core: one streamed event of a `model/proxy/execute` request.
 */
export type ModelProxyEventParams = { requestId: RequestId, event: ProxyEvent, };

/**
 * Server core → a connection with `capabilities.modelProxy`: run one model call
 * with this machine's accounts. Completion is the response; losing the
 * connection resolves the call `cancelled`.
 */
export type ModelProxyExecuteParams = { call: ProxyCall, };

/**
 * Electron → server core: these `model/proxy/execute` requests are still being run; the first beat of a request claims it, each renews its lease.
 */
export type ModelProxyHeartbeatParams = { requestIds: Array<RequestId>, };

/**
 * A failed call answers with a JSON-RPC error whose data is a
 * [`crate::v2::model_proxy::ProxyFailure`].
 */
export type ModelProxyResult = { result: ProxyAnswer, };

/**
 * Electron → its local core: stop the `modelProxy/run` run `run_id` (the abort of a
 * `model/proxy/cancel`).
 */
export type ModelProxyRunCancelParams = { runId: string, };

/**
 * Local core → Electron: one streamed event of a `modelProxy/run` request.
 */
export type ModelProxyRunEventParams = { runId: string, event: ProxyEvent, };

/**
 * Electron → its local core: execute a proxied call.
 */
export type ModelProxyRunParams = {
/**
 * Stream id the local core stamps on `modelProxy/run/event`.
 */
runId: string, call: ProxyCall,
/**
 * The providers this server may use through this PC: the host's saved list, `null` for every provider enabled here. Always sent: a message without it is refused, never read as every provider.
 */
allowedProviders: Array<string> | null, };

/**
 * Server core → the connection running a `model/proxy/execute` session send: the owner's verdict on the POST its
 * `model/proxy/event` `tailAsk` named `ask`.
 */
export type ModelProxyTailParams = { requestId: RequestId, ask: number, verdict: ProxyVerdict, };

export type ModelRequestPhase = "started" | "completed" | "failed";

/**
 * `thread/modelRequest/updated`: one provider request of a turn (Node `model.request.*`).
 * Request ids are `model_request_<index>`, the index counting from 1.
 */
export type ModelRequestUpdatedParams = { threadId: ThreadId, turnId: TurnId, requestId: string, requestIndex: number, phase: ModelRequestPhase,
/**
 * On `completed` and `failed`.
 */
durationMs?: number,
/**
 * Node's usage delta summary of the request, on `completed`.
 */
usage?: JsonValue,
/**
 * On `completed`: the tool calls the response streamed, in stream order, each `{ id, name, arguments }` (Node's
 * `onAssistantToolCallObserved`, which a headless exec shows as the call's `item.started` before the request's
 * completion). Absent when the response called no tool.
 */
toolCalls?: Array<JsonValue>, };

/**
 * A configured route reached by `instructions/previewModelRuleMatches`.
 */
export type ModelRuleMatchedRoute = { role: ModelRuleRole,
/**
 * Agent or bot id for `agent`, `bot`, and `mixy` routes; omitted for `lead`.
 */
agentId?: string,
/**
 * Stored display name for `bot` and `mixy` routes when set; omitted when absent so the renderer translates by `role`/`agentId`.
 */
name?: string,
/**
 * True when this entry is in the route's fallback chain rather than its primary route.
 */
fallback: boolean, provider: string, model: string,
/**
 * True when the route's effective response language is unknown; only a rule without a `language` filter reaches such a route.
 */
languageUnknown: boolean, };

/**
 * Session role of a route in `instructions/previewModelRuleMatches`.
 */
export type ModelRuleRole = "lead" | "mixy" | "bot" | "agent";

/**
 * Today's `DesktopModelSelection`.
 */
export type ModelSelection = { provider: string, model: string, effort?: string, fast?: boolean, autoEffort?: boolean, effortAuto?: boolean, modelParameters?: { [key in string]?: string }, contextPercent?: number, contextTokens?: number,
/**
 * The account the route's primary model is pinned to; `null` clears the pin, absent keeps it.
 */
account?: string | null,
/**
 * The Lead's ordered fallback models; `[]` clears, absent keeps.
 */
fallbacks?: Array<ModelSelection>,
/**
 * Compare-and-set: applied only while the target route has no model.
 */
onlyIfEmpty?: boolean, };

/**
 * Mutation column of a method row.
 */
export type Mutation = { "kind": "none" } | { "kind": "op", "domain": OpDomain };

/**
 * Today's `DesktopNewTaskDraft`.
 */
export type NewTaskDraft = { projectPath?: string, route?: ModelSelection, workflowId?: string, orchestrationMode?: OrchestrationMode,
/**
 * Today's `DesktopNewTaskWorktree`. `newWorktree`, beside a `branch` and only for a core whose
 * `project/getProjectBranchMenu` says `acceptsNewWorktree`: `false` works in the checkout that holds the branch, else in the
 * project folder switched to it (`create` makes it there), and never makes a worktree; `true` makes a worktree with a new
 * branch that starts at `branch` and merges into it (with `create`: as without the field).
 */
worktree?: JsonValue,
/**
 * The name the user gave the draft: the task is created with it as the user's own title (`thread/name/set`'s), which no
 * generated title replaces. Blank is no name.
 */
title?: string, };

/**
 * One device's preferences (this PC under device id `pc`, a paired device under its client id).
 */
export type NotificationDevicePreferences = { scope: NotificationScope, events: NotificationEvents,
/**
 * Final answers and errors of turns a schedule or webhook started.
 */
automaticRuns: boolean, quietHours: NotificationQuietHours,
/**
 * Paired devices: wait while this PC has recent user input.
 */
holdWhileDesktopActive: boolean,
/**
 * This PC: flash the taskbar.
 */
taskbarFlash: boolean, };

/**
 * Which kinds of event notify.
 */
export type NotificationEvents = { finished: boolean, question: boolean, approval: boolean, error: boolean, };

/**
 * The value of config key `notifications`.
 */
export type NotificationPreferences = {
/**
 * When the store was first written: devices paired before it keep today's behaviour.
 */
migratedAt: number,
/**
 * By device id.
 */
devices: { [key in string]?: NotificationDevicePreferences }, overrides: Array<ConversationNotificationOverride>, };

export type NotificationQuietDays = "every" | "weekdays" | "weekends";

export type NotificationQuietHours = { enabled: boolean,
/**
 * `HH:MM` on the PC's local clock; an end at or before the start spans midnight.
 */
start: string, end: string, days: NotificationQuietDays,
/**
 * Questions and approvals still notify inside quiet hours.
 */
allowWaiting: boolean, };

export type NotificationScope = "all" | "bots" | "off";

/**
 * What a conversation override is attached to.
 */
export type NotificationTarget = { kind: NotificationTargetKind,
/**
 * 1–200 of `[A-Za-z0-9_.:-]`.
 */
id: string, };

export type NotificationTargetKind = "session" | "agent" | "room";

/**
 * Params of `notify/state`: none.
 */
export type NotifyStateParams = Record<string, never>;

/**
 * Result of `notify/state`.
 */
export type NotifyStateResult = {
/**
 * The desktop host answered that this PC shows OS notifications (`Notification.isSupported()`).
 */
supported: boolean,
/**
 * The config's `notifications` subtree after the defaults were written (`null` while it has none).
 */
notifications: JsonValue, };

/**
 * Params of `notify/test`.
 */
export type NotifyTestParams = { opId: OpId, target?: string, };

/**
 * Owner scope of a mutation's op record (P §9.2). For a method whose
 * serialization scope resolves to a thread, the op scope is that thread.
 */
export type OpDomain = "core" | "thread" | "config" | "account" | "agent" | "instructions" | "connector" | "project" | "projectFs" | "transfer" | "lsp" | "document" | "media" | "channel" | "import" | "mcp" | "skills" | "plugins" | "localProvider" | "terminal" | "process" | "git" | "github" | "remoteAccess" | "notify" | "room" | "memory" | "update" | "voice" | "diagnostics" | "feedback" | "approval" | "host" | "storage" | "stats";

/**
 * Client-generated UUIDv7 that makes a mutation idempotent (P §9.1).
 */
export type OpId = string;

/**
 * `thread:<id>` or a domain name (`config`, `project`, …).
 */
export type OpScopeName = string;

export type OpStatusEntry = { opId: OpId, } & ({ "state": "applied", seq?: number, result?: JsonValue, } | { "state": "rejected", error: JsonValue, } | { "state": "inProgress" } | { "state": "externalUnknown", effect: string, target: string, } | { "state": "notApplied" } | { "state": "expired" });

export type OpStatusParams = { scope: OpScopeName, opIds: Array<OpId>,
/**
 * Record every unknown id newer than the watermark as fenced before answering.
 */
fence: boolean, };

export type OpStatusResponse = { ops: Array<OpStatusEntry>, };

export type OrchestrationMode = "none" | "focused" | "balanced" | "swarm";

/**
 * Who issued a call: the connection origin (P §4.1, DS §4.2). Shared by
 * core-api (`PermissionDenied.origin`) and the method table.
 */
export type Origin = "local" | "ssh" | "relay";

export type PageDescriptor = { pageId: string, tabId: string, sessionId: string, background: boolean,
/**
 * This call made the page: a command that fails on it closes it when it still holds no document.
 */
created: boolean,
/**
 * A turn that ends badly may close the page: an agent's hidden helper the person did not keep, or the page a session's first command
 * made. A page the person can see, a user tab or a page kept alive is never disposable.
 */
disposable: boolean, facts: PageFacts, };

/**
 * Everything the core needs to know about a page's state; `seq` rises with every change the host reports, so a gap is a lost event.
 */
export type PageFacts = { pageId: string, seq: number, documentId: string,
/**
 * Changes when a document is loaded and stays when only the URL changed inside it (a pushState or hash navigation
 * gives a new `document_id` and keeps this one); the console log and the failure list belong to it. Absent: the
 * `document_id` stands for it.
 */
loadId?: string, url: string, title: string, favicon?: string, loading: boolean, mainFrameLoading: boolean, alive: boolean, crashed: boolean, fault?: string, background: boolean, visible: boolean, zoom: number, pendingDialog?: BrowserPendingDialog, dismissedDialog?: BrowserDismissedDialog, pendingFileChooser?: BrowserPendingFileChooser, actor?: BrowserPageActor, userInputAt?: number, childSessions: Array<BrowserChildSession>,
/**
 * The page ids of popups this page opened.
 */
openedPopups: Array<string>, refusedRequests?: Array<BrowserRefusedRequest>, };

/**
 * Today's `DesktopPastedText`.
 */
export type PastedText = { id: number, text?: string, attachmentRef?: string, sizeBytes?: number, chars?: number, filename?: string, mimeType?: string,
/**
 * Where the file was picked, on the PC the core runs on.
 */
sourcePath?: string, source?: string, };

/**
 * Result of `pcAccess/approve`. `detail` is an English diagnostic for logs, never shown as copy; `exitCode` is
 * the installer's own exit code when a `failed` came from it exiting (the row shows it as a translated line).
 */
export type PcAccessApproval = { outcome: PcAccessOutcome, detail?: string, exitCode?: number, };

/**
 * Params of `pcAccess/approve`: none. The person is at the PC: this is the one UAC prompt.
 */
export type PcAccessApproveParams = Record<string, never>;

/**
 * How an Approve ended.
 */
export type PcAccessOutcome = "installed" | "updated" | "enrolled" | "declined" | "failed" | "in-progress" | "nothing" | "other-user" | "unavailable";

/**
 * The revocations still owed to the service: the access keys of removed pairings whose revoke is not confirmed,
 * and a count that is above zero while revocations may be missing (a damaged or full record, an unreadable key).
 */
export type PcAccessOwed = { keys: Array<string>, unknown: number, };

/**
 * Result of `pcAccess/readiness`.
 */
export type PcAccessReadiness = {
/**
 * The service is installed and matches the bundled one.
 */
installed: boolean,
/**
 * The service is installed but differs from the bundled one: Approve updates it.
 */
outdated: boolean,
/**
 * Paired phones' keys the installed service holds.
 */
enrolledKeys: number,
/**
 * Paired phones' keys it lacks (all of them while it is not installed): what Approve enrolls.
 */
missingKeys: Array<string>,
/**
 * Revocations still owed; nothing is enrolled while any is owed, until Approve applies them.
 */
owed: PcAccessOwed,
/**
 * PC access exists on this machine (false where the helper cannot be asked).
 */
supported: boolean,
/**
 * Another Windows account owns the service (informational: Approve changes nothing).
 */
otherUser: boolean,
/**
 * A paired phone's delegated enroll was refused in a way only elevation fixes (delegation off or denied)
 * and no delegated enroll of it is running: the row offers Approve for the new phone.
 */
needsEnroll: boolean, };

/**
 * Params of `pcAccess/readiness`: none.
 */
export type PcAccessReadinessParams = Record<string, never>;

export type PendingUndoPhase = "stopping" | "prepared" | "installing" | "abandoning" | "needsAttention";

/**
 * Pending or recently settled undo state carried on `thread/snapshot` and `thread/pendingUndo/updated`.
 */
export type PendingUndoState = { opId: OpId, position: string, mode: UndoMode, phase: PendingUndoPhase, startedAt?: number, receipt?: ThreadUndoResponse, };

export type PermissionsRequestParams = {
/**
 * Offered permission scopes.
 */
scopes: Array<JsonValue>, request: JsonValue, threadId: ThreadId, turnId?: TurnId, itemId?: ItemId,
/**
 * Top-level chat that shows a sub-agent's request.
 */
surfaceThreadId?: ThreadId,
/**
 * Delegation chain from the surface thread to the asking thread.
 */
chain?: Array<ThreadId>, requestedAt: number, expiresAt?: number,
/**
 * Per-surface presentation order; the lowest is the active card (P §8.5).
 */
order: number, };

/**
 * Where a pinned-here window stands relative to the app window's content bounds: its top-left `dx` from the left edge (or,
 * `right`, from the right edge, positive leftward), and `dy` from the top (or, `bottom`, the bottom).
 */
export type PetHereAnchor = { right: boolean, bottom: boolean, dx: bigint, dy: bigint,
/**
 * Measured against the composer card instead of the content bounds.
 */
composer?: boolean, };

/**
 * A saved free-floating window position (screen px).
 */
export type PetPoint = { x: bigint, y: bigint, };

export type PlacementClamp = { point: PlacementPoint, size: PlacementSize, workArea: PlacementRect, };

export type PlacementClampFree = { point: PlacementPoint, scale: number, workArea: PlacementRect, };

/**
 * The app window's composer card (CSS px), the bottom edge of the pill above it, and the pill's extent.
 */
export type PlacementComposer = { rect: PlacementRect, island?: number, islandSpan?: PlacementIslandSpan, };

/**
 * A display: its id and its work area (screen px).
 */
export type PlacementDisplay = { id: bigint, workArea: PlacementRect, };

export type PlacementDisplayFor = { point: PlacementPoint, size: PlacementSize, displays: Array<PlacementDisplay>, };

export type PlacementHereAnchor = { point: PlacementPoint, sprite: PlacementRect, content: PlacementRect, };

export type PlacementHerePosition = { anchor: PetHereAnchor, content: PlacementRect, };

/**
 * The extent of the status island's pill (CSS px).
 */
export type PlacementIslandSpan = { left: number, right: number, top: number, };

export type PlacementPinned = { content: PlacementRect, composer: PlacementComposer, zoom: number, scale: number, };

/**
 * A point in screen px.
 */
export type PlacementPoint = { x: number, y: number, };

export type PlacementPositionOn = { display: PlacementDisplay, prefs: DesktopPetPrefs, scale: number, };

/**
 * A rectangle in screen px (or, for a composer card, the app's CSS px).
 */
export type PlacementRect = { x: number, y: number, width: number, height: number, };

/**
 * The window's size at a pet scale: its window, sprite box and core width.
 */
export type PlacementScale = {
/**
 * One of 50, 60, ... 200.
 */
scale: number, };

/**
 * A size in px.
 */
export type PlacementSize = { width: number, height: number, };

/**
 * Params of `plugins/addPlugin`.
 */
export type PluginsAddPluginParams = { opId: OpId, threadId?: ThreadId, source: JsonValue, };

/**
 * Params of `plugins/pluginsStatus`.
 */
export type PluginsPluginsStatusParams = { threadId?: ThreadId, };

/**
 * Params of `plugins/reloadPlugins`.
 */
export type PluginsReloadPluginsParams = { opId: OpId, threadId?: ThreadId, };

/**
 * Params of `plugins/removePlugin`.
 */
export type PluginsRemovePluginParams = { opId: OpId, threadId?: ThreadId, plugin: JsonValue, };

/**
 * Params of `plugins/setPluginEnabled`.
 */
export type PluginsSetPluginEnabledParams = { opId: OpId, threadId?: ThreadId, plugin: JsonValue, enabled: boolean, };

/**
 * Params of `plugins/updatePlugin`.
 */
export type PluginsUpdatePluginParams = { opId: OpId, threadId?: ThreadId, plugin: JsonValue, };

/**
 * A server port forwarded to `127.0.0.1:<localPort>` on this PC.
 */
export type PortForward = { remotePort: number,
/**
 * 0 until the first local port is chosen.
 */
localPort: number, status: PortForwardStatus,
/**
 * Why it stopped, for `error`.
 */
message?: string, notice?: SshMessage, };

export type PortForwardStatus = "starting" | "active" | "error";

/**
 * `connections/ports/dismiss`.
 */
export type PortsDismissParams = { connectionId: string, port: number, };

/**
 * `connections/ports/forward`; `localPort: null` picks the same number when free.
 */
export type PortsForwardParams = { connectionId: string, remotePort: number, localPort: number | null, };

/**
 * `connections/ports/stop`.
 */
export type PortsStopParams = { connectionId: string, remotePort: number, };

export type PowerEvent = "suspend" | "resume";

/**
 * The page state a mutating call was decided against; the host checks it synchronously right before the CDP send and refuses with -32010 when it no longer holds.
 */
export type Precondition = { documentId: string, origin?: string, url?: string, childSessions?: Array<string>, receiverKey?: string, snapshotId?: string, };

export type ProcessExitedParams = { processHandle: ProcessHandle, code?: number, signal?: string, };

/**
 * Process handle of `process/*` (client-chosen, connection-owned).
 */
export type ProcessHandle = string;

export type ProcessInputParams = { processHandle: ProcessHandle, bytesB64: string, };

/**
 * Params of `process/kill`.
 */
export type ProcessKillParams = { processHandle: ProcessHandle, };

export type ProcessOutputDeltaParams = { processHandle: ProcessHandle, bytesB64: string,
/**
 * A terminal relay frame whose cut fell inside a non-BMP character (Node's frames are cut in UTF-16 units): the lone low surrogate
 * that comes before the bytes' text.
 */
leadUnit?: number,
/**
 * The lone high surrogate that comes after the bytes' text, for the same cut.
 */
tailUnit?: number, };

/**
 * Params of `process/resizePty`.
 */
export type ProcessResizePtyParams = { processHandle: ProcessHandle, cols: number, rows: number, };

export type ProcessSpawnParams = { opId: OpId, processHandle: ProcessHandle, argv?: Array<string>,
/**
 * A shell command line (instead of `argv`).
 */
shell?: string, cwd?: string, env?: { [key in string]?: string }, pty?: PtySize,
/**
 * `tool{threadId,toolCallId}` | `terminalTab{tabId}` | `lsp{root,lang}` | `internal`.
 */
owner: JsonValue, outputMode?: string, timeoutMs?: number, };

/**
 * Params of `process/writeStdin`.
 */
export type ProcessWriteStdinParams = { processHandle: ProcessHandle, bytesB64: string, closeStdin?: boolean, };

/**
 * Params of `project/clearProjectUndoSnapshots`.
 */
export type ProjectClearProjectUndoSnapshotsParams = { opId: OpId, threadId?: ThreadId, projectPath: string, expectedRepositoryRoot: string, expectedBytes: number, };

/**
 * Params of `project/codeGraph`.
 */
export type ProjectCodeGraphParams = { path: string, mode: string, query: string, };

/**
 * Params of `project/create`.
 */
export type ProjectCreateParams = { opId: OpId, path: string, };

/**
 * Params of `project/delete`.
 */
export type ProjectDeleteParams = { opId: OpId, path: string, };

/**
 * Params of `project/deleteWorktree`.
 */
export type ProjectDeleteWorktreeParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/directory`.
 */
export type ProjectDirectoryParams = { path: string,
/**
 * Answer the registered Project's real path even when `path` names a managed worktree of it.
 */
owner?: boolean,
/**
 * Answer `path` itself as the root of a standalone folder (a folder opened without registering a Project).
 */
standalone?: boolean, };

/**
 * Params of `project/ensureDirectory`.
 */
export type ProjectEnsureDirectoryParams = { opId: OpId, path: string, };

/**
 * Params of `projectFs/backup/delete`.
 */
export type ProjectFsBackupDeleteParams = { opId: OpId, sourcePath: string, };

/**
 * Params of `projectFs/backup/read`.
 */
export type ProjectFsBackupReadParams = { sourcePath: string, };

/**
 * Params of `projectFs/backup/write`.
 */
export type ProjectFsBackupWriteParams = { opId: OpId, sourcePath: string, content: string, expectedContent: string, };

/**
 * Params of `projectFs/browseDirs`.
 */
export type ProjectFsBrowseDirsParams = { path: string, includeHidden?: boolean, };

/**
 * Params of `projectFs/captureSnapshot`.
 */
export type ProjectFsCaptureSnapshotParams = { root: string, rel: string,
/**
 * A paired device's one-file grant, as on `projectFs/readText`; the window then captures the granted file alone.
 */
accessToken?: string, };

/**
 * Params of `projectFs/copy`.
 */
export type ProjectFsCopyParams = { opId: OpId, root: string, rel: string, targetDirRel: string, };

/**
 * Params of `projectFs/create`.
 */
export type ProjectFsCreateParams = { opId: OpId, root: string, relDir: string, name: string, directory: boolean, };

/**
 * Params of `projectFs/entryPath`.
 */
export type ProjectFsEntryPathParams = { root: string, rel: string,
/**
 * A paired device's one-file grant, as on `projectFs/readText`.
 */
accessToken?: string, };

/**
 * Params of `projectFs/grant/describe` (Node's `describeLocalPaths`, selected-file-access.ts): stat each path (1 to 100)
 * and say which project it is in, or, when `mint` is true and it is outside every project, hand back a one-file grant.
 */
export type ProjectFsGrantDescribeParams = { paths: Array<string>,
/**
 * Mint a grant for a file outside every project (the desktop sends `true` unless a link only needs its name).
 */
mint?: boolean,
/**
 * The session the paths are described for; its project list decides which project owns a path.
 */
sessionId?: string, };

/**
 * Params of `projectFs/grant/redeem` (Node's `requireGrant`, selected-file-access.ts): the file a grant names, checked
 * against the path the caller asks for; answers the file's folder and name.
 */
export type ProjectFsGrantRedeemParams = { accessToken: string, projectPath: string, relPath: string, };

/**
 * Params of `projectFs/listDir`.
 */
export type ProjectFsListDirParams = { root: string, rel: string, };

/**
 * Params of `projectFs/localPage/assetType` (Node's `pageAssetType`): `root` and `file` are absolute; `dataRoot` (inside root, default root) is where data and document types are served.
 */
export type ProjectFsLocalPageAssetTypeParams = { root: string, file: string, dataRoot?: string, };

/**
 * Params of `projectFs/localPage/origin` (local-page-server.ts `localPageOrigin`): none; answers the page server's origin.
 */
export type ProjectFsLocalPageOriginParams = Record<string, never>;

/**
 * Params of `projectFs/localPage/revokeOwner` (Node's `revokeLocalPagesForOwner`, local-page-server.ts): end every page
 * lease an owner (a desktop window) holds. Internal: the desktop's main process calls it when a window closes.
 */
export type ProjectFsLocalPageRevokeOwnerParams = { ownerId: string, };

/**
 * Params of `projectFs/localPageUrl`.
 */
export type ProjectFsLocalPageUrlParams = { root: string, rel: string,
/**
 * A paired device's one-file grant, as on `projectFs/readText`; the page then serves that file alone.
 */
accessToken?: string,
/**
 * The desktop window that asked: its leases end when it closes (`projectFs/localPage/revokeOwner`).
 */
ownerId?: string, };

/**
 * Params of `projectFs/localPage/virtual` (Node's `localVirtualPageUrl`, local-page-server.ts): the files of an in-memory page; `index.html` is required.
 */
export type ProjectFsLocalPageVirtualParams = { files: Array<VirtualPageFile>,
/**
 * The desktop window that asked: its leases end when it closes (`projectFs/localPage/revokeOwner`).
 */
ownerId?: string, };

/**
 * Params of `projectFs/move`.
 */
export type ProjectFsMoveParams = { opId: OpId, root: string, rel: string, targetDirRel: string, };

/**
 * Params of `projectFs/previewFile`: what a paired device's file preview needs to know before it reads (Node's `previewProjectFile`).
 */
export type ProjectFsPreviewFileParams = { root: string, rel: string,
/**
 * A paired device's one-file grant, as on `projectFs/readText`.
 */
accessToken?: string,
/**
 * An HTML page as a paired phone builds it, instead of what the file is: `{known?, first?}` answers its text, `{ranges}` pieces of its file, `{assets, room}` many of the files it names (`visualize_pane::project_page`, `project_assets`).
 */
page?: JsonValue,
/**
 * A picture made for the phone's screen, with what the file is: `{width, height, known?}` in pixels, `known` the version the phone holds (`fitted::FitAsk`).
 */
fit?: JsonValue, };

/**
 * Params of `projectFs/previewRange`: one bounded window of a previewable file (Node's `previewProjectFileRange`).
 */
export type ProjectFsPreviewRangeParams = { root: string, rel: string, accessToken?: string, offset: number, length: number, };

/**
 * Params of `projectFs/readEditorSettings`.
 */
export type ProjectFsReadEditorSettingsParams = { root: string, rel: string, workspaceFile?: string, };

/**
 * Params of `projectFs/readLocal`.
 */
export type ProjectFsReadLocalParams = { path: string,
/**
 * The file's bytes are not in the answer, which names a transfer of them to page through
 * (`transfer/readRange`, then `transfer/endRead`): a 20 MB file is more than one answer carries.
 */
paged?: boolean | null, };

/**
 * Params of `projectFs/readText`.
 */
export type ProjectFsReadTextParams = { root: string, rel: string,
/**
 * A paired device's one-file grant (`transfer/grant/mint`): `root` and `rel` are then Node's `projectPath` and `relPath`.
 */
accessToken?: string,
/**
 * Read as a paired device does (Node's `readProjectTextFileAuthorized`): the file is opened first and the open file is checked.
 */
authorized?: boolean,
/**
 * Answer only `maxChars` code points of the text, from code point `fromChar`; the answer then carries `nextChar` while text remains.
 */
fromChar?: number, maxChars?: number,
/**
 * The `readId` the first window's answer carried: the windows after it are served from that one read of the file (the file is not
 * opened again), so a file replaced between two windows does not mix versions.
 */
readId?: string, };

/**
 * Params of `projectFs/recovery`.
 */
export type ProjectFsRecoveryParams = { opId: OpId, root: string, action: string, id?: string, revision?: string, };

/**
 * Params of `projectFs/rename`.
 */
export type ProjectFsRenameParams = { opId: OpId, root: string, rel: string, newName: string, };

/**
 * Params of `projectFs/replaceText`.
 */
export type ProjectFsReplaceTextParams = { opId: OpId, root: string, options: JsonValue, replacement: string, relPaths?: Array<string>, };

/**
 * Params of `projectFs/searchText`.
 */
export type ProjectFsSearchTextParams = { root: string, options: JsonValue, };

/**
 * Params of `projectFs/statLocal`.
 */
export type ProjectFsStatLocalParams = { paths: Array<string>, };

/**
 * Params of `projectFs/stat`.
 */
export type ProjectFsStatParams = { root: string, rel: string,
/**
 * A paired device's one-file grant, as on `projectFs/readText`.
 */
accessToken?: string, };

/**
 * Params of `projectFs/trash`.
 */
export type ProjectFsTrashParams = { opId: OpId, root: string, rel: string,
/**
 * The OS trash is the desktop window's (Node's `trashItem` host request): the core confines the path and asks the window.
 */
viaHost?: boolean, };

/**
 * Params of `projectFs/workspaceFile/read`.
 */
export type ProjectFsWorkspaceFileReadParams = { workspaceFile: string, };

/**
 * Params of `projectFs/workspaceFile/write`.
 */
export type ProjectFsWorkspaceFileWriteParams = { opId: OpId, workspaceFile: string, folders: JsonValue, };

/**
 * Params of `projectFs/writeTextBatch`.
 */
export type ProjectFsWriteTextBatchParams = { opId: OpId, root: string, files: JsonValue, };

/**
 * Params of `projectFs/writeText`.
 */
export type ProjectFsWriteTextParams = { opId: OpId, root: string, rel: string, content: string, expectedContent: string, encoding?: string,
/**
 * A paired device's one-file grant, as on `projectFs/readText`.
 */
accessToken?: string, };

/**
 * Params of `project/getProjectBranchMenu`.
 */
export type ProjectGetProjectBranchMenuParams = { threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/getProjectConnectors`.
 */
export type ProjectGetProjectConnectorsParams = { threadId?: ThreadId, projectPath: string, };

/**
 * Params of `project/getProjectUndoSnapshots`.
 */
export type ProjectGetProjectUndoSnapshotsParams = { threadId?: ThreadId, projectPath: string, };

/**
 * Params of `project/inspectProjectBranch`.
 */
export type ProjectInspectProjectBranchParams = { threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/keepWorktree`.
 */
export type ProjectKeepWorktreeParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/list`.
 */
export type ProjectListParams = Record<string, never>;

/**
 * Params of `project/listWorktrees`.
 */
export type ProjectListWorktreesParams = { threadId?: ThreadId, };

/**
 * Params of `project/manageProjectBranch`.
 */
export type ProjectManageProjectBranchParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/mergeProjectBranch`.
 */
export type ProjectMergeProjectBranchParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/previewWorktreeCleanup`.
 */
export type ProjectPreviewWorktreeCleanupParams = { threadId?: ThreadId, input?: JsonValue, };

/**
 * Params of `project/pruneWorktrees`.
 */
export type ProjectPruneWorktreesParams = { opId: OpId, threadId?: ThreadId, input?: JsonValue, };

/**
 * Params of `project/read`.
 */
export type ProjectReadParams = { path: string, };

/**
 * Params of `project/recoveryDirectory`.
 */
export type ProjectRecoveryDirectoryParams = { path: string, };

/**
 * Params of `project/removeWorktree`.
 */
export type ProjectRemoveWorktreeParams = { opId: OpId, threadId?: ThreadId, input?: JsonValue, options?: JsonValue, };

/**
 * Params of `project/restoreWorktree`.
 */
export type ProjectRestoreWorktreeParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/selectProjectBranch`.
 */
export type ProjectSelectProjectBranchParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/setArchivedSessionWorktrees`.
 */
export type ProjectSetArchivedSessionWorktreesParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `project/setProjectConnectorEnabled`.
 */
export type ProjectSetProjectConnectorEnabledParams = { opId: OpId, threadId?: ThreadId, projectPath: string, connectorId: string, enabled: boolean, options?: JsonValue, };

/**
 * Params of `project/taskWorkspace`.
 */
export type ProjectTaskWorkspaceParams = Record<string, never>;

/**
 * Params of `project/touch`.
 */
export type ProjectTouchParams = { opId: OpId, path: string, };

/**
 * Params of `project/update`.
 */
export type ProjectUpdateParams = { opId: OpId, path: string, alias: JsonValue, };

/**
 * Today's `DesktopPromptAttachment`.
 */
export type PromptAttachment = { id: number,
/**
 * Always `image` today.
 */
type: string, content?: string, attachmentRef?: string, sizeBytes?: number, mediaType: string, filename?: string, sourcePath?: string, metadataText?: string, originalRef?: string, originalMediaType?: string, };

/**
 * Today's `DesktopPromptContent`: a string or an array of parts.
 */
export type PromptContent = string | Array<PromptPart>;

/**
 * Value of `thread/promptHistory/updated`.
 */
export type PromptHistoryChange = { "kind": "added", prompt: string, } | { "kind": "replaced", prompts: Array<string>, };

/**
 * One part of a prompt (today's `DesktopPromptContent` array form).
 */
export type PromptPart = { "type": "text", text?: string, textKind?: string, attachmentRef?: string, sizeBytes?: number, mimeType?: string, filename?: string,
/**
 * Where the file was picked, on the PC the core runs on.
 */
sourcePath?: string,
/**
 * The core's own text the model gets in the content's place; a client's is replaced.
 */
reference?: string,
/**
 * The files a core-made note names: the model reads its text, the transcript does not show it.
 */
attachmentReference?: JsonValue, } | { "type": "image",
/**
 * Base64 bytes; a part that names a stored `attachment_ref` instead has none.
 */
data?: string, mimeType: string, attachmentRef?: string, sizeBytes?: number, filename?: string,
/**
 * Where the image was picked, on the PC the core runs on.
 */
sourcePath?: string,
/**
 * The id of the `pastedImages` entry this image is: what ties the entry's name and place to it, whatever order
 * either is in. Anything but a positive integer names no entry and is left out.
 */
pasteId?: number, } | { "type": "file", data?: string, mimeType: string, filename?: string, attachmentRef?: string, sizeBytes?: number,
/**
 * Where the file was picked, on the PC the core runs on.
 */
sourcePath?: string,
/**
 * The core's own text the model gets in the content's place; a client's is replaced.
 */
reference?: string, };

export type PromptPriority = "now" | "next" | "later";

export type PromptRestore = { id: string, ids: Array<string>, text: string, device: string, at: number, };

export type ProviderAccountChange = { provider: string, accountId: string, at: number, };

export type ProviderErrorDetail = { provider: string, status?: number, kind: string,
/**
 * Delivery state of the failed attempt (SPEC §4.9).
 */
delivery?: DeliveryState, };

/**
 * A provider (`anthropic`, `openai-oauth`, `custom-<uuid>`, …).
 */
export type ProviderId = string;

export type ProxyAccountRouting = { provider: string, accountId: string, sessionAccountId: string | null, };

/**
 * The answer to a [`ProxyCall`].
 */
export type ProxyAnswer = { "result": "sent", attempts: number, } | { "result": "models", models: Array<ProxyModel>,
/**
 * Whether the PC has an authoritative listing, even when it is empty.
 */
complete?: boolean,
/**
 * Why `models` are not the PC's whole answer, as its latest listing stated it; `shouldRetry` is `false` when the PC
 * tells it (the user can act on it). Absent when they are, or when no cause is known.
 */
reason?: ProxyFailure, } | { "result": "usable", usable: boolean, } | { "result": "route", route: ProxyWireRoute | null, } | { "result": "providerConfig",
/**
 * In the order the PC advertised them: a JSON object on the wire, whose key order Node keeps
 * (the setup lists custom providers in it).
 */
providers: { [key in string]?: ProxyProviderInfo },
/**
 * Whether the PC's registry is loaded. An older PC omits it, and the server then reads the
 * answer as loaded only when it names an enabled provider.
 */
ready?: boolean, } | { "result": "failed", failure: ProxyFailure, };

/**
 * A file part's bytes. The sender's attachment-store reference means nothing on the PC, so it
 * is never carried: the sender inlines the bytes (under its byte budget), and a reference that
 * stays travels as `unavailable`.
 */
export type ProxyBinary = { "kind": "base64", data: string, } | { "kind": "unavailable" };

export type ProxyBudget = { transportMs: number, semanticMs: number, };

export type ProxyCacheTier = "tier3" | "env";

/**
 * What the remote runtime asks of the PC's providers (`ModelProxyProvider`,
 * `quota-reading.mjs:93`, `loadModelProxyProviderConfig`).
 */
export type ProxyCall = { "method": "send", provider: string, request: ProxyRequest, } | { "method": "sessionSend", provider: string, request: ProxyRequest, } | { "method": "listModels", provider: string, refresh: boolean, learnMedia?: string | null, } | { "method": "quotaUsable", provider: string, model: string, } | { "method": "resolveWireRoute", provider: string, model: string, context: ProxyRouteContext, } | { "method": "providerConfig" };

/**
 * Why a session's transcript cannot be reused on the route asked (`cache_tail::Cold`).
 */
export type ProxyCold = "expired" | "unproven";

export type ProxyContent = string | Array<ProxyPart>;

/**
 * The input-cache counters of one response, absent kept apart from zero (`cache_tail::Counters`).
 */
export type ProxyCounters = { read: number | null, created: number | null, created5m: number | null, created1h: number | null, };

/**
 * A custom provider's reasoning wire contract (``CustomReasoning``).
 */
export type ProxyCustomReasoning = { wireFormat: string, wireValues: { [key in string]?: string }, replay: boolean, };

export type ProxyDelivery = "notSent" | "ambiguous" | "accepted";

export type ProxyDocument = { "kind": "base64", mediaType: string, data: string, } | { "kind": "text", mediaType: string | null, data: string, } | { "kind": "content", content: JsonValue, };

export type ProxyEffortProjection = { initialEffort: string,
/**
 * `(message index, effort)` pairs; a JSON object would key them by text.
 */
updates: Array<[number, string]>, };

export type ProxyErrorKind = "overloaded" | "rateLimited" | "quotaExhausted" | "entitlement" | "billing" | "auth" | "permission" | "contextOverflow" | "requestTooLarge" | "policy" | "serviceTierUnavailable" | "invalidRequest" | "imageRejected" | "replayRejected" | "toolSchemaRejected" | "transient" | "unknown";

/**
 * One stream event of an attempt (`StreamEvent`).
 */
export type ProxyEvent = { "type": "itemStart", item: ProxyItemKind, phase: ProxyPhase | null, } | { "type": "textDelta", text: string, } | { "type": "reasoningDelta", text: string, } | { "type": "progressDelta", text: string, } | { "type": "thinkingTokens", tokens: number, } | { "type": "reasoningReplay", replay: ProxyReplay, } | { "type": "toolCallStart", id: string, name: string, } | { "type": "toolCallIdRenamed", from: string, to: string, } | { "type": "toolCallArgsDelta", id: string, delta: string, } | { "type": "toolCallDone", call: ProxyToolCall, } | { "type": "usage", usage: ProxyUsage, } | { "type": "refusal", text: string, } | { "type": "citation", value: JsonValue, } | { "type": "serverToolBlock", value: JsonValue, } | { "type": "providerKeepalive" } | { "type": "progress", kind: ProxyProgress, } | { "type": "chunkProgress", kind: ProxyProgress | null, } | { "type": "finalContent", text: string, } | { "type": "returnedCalls", calls: Array<ProxyToolCall>, } | { "type": "thinkingBlocks", value: JsonValue, } | { "type": "providerState", state: JsonValue, } | { "type": "notice", message: string, warn: boolean, notice?: ProxyNoticePayload | null, } | { "type": "servedModel", model: string, } | { "type": "providerMetadata", value: JsonValue, } | { "type": "responseId", id: string, } | { "type": "accountRouting", provider: string, accountId: string, sessionAccountId: string | null, } | { "type": "accountSwitching", message: string, retryAt?: number, } | { "type": "accountChanged", provider: string, at: number, } | { "type": "toolExcluded", name: string, index: number, pointer: string, reason: string, message: string, } | { "type": "wireRerouted", route: JsonValue, } | { "type": "outputStarted" } | { "type": "contentSummary", has_thinking: boolean, block_types: Array<string>, } | { "type": "completed", stop: ProxyStop | null, pricingModel: string | null, requestMs: number | null, } | { "type": "attemptDiscarded" } | { "type": "attemptAbandoned", usage: ProxyUsage, model: string | null, } | { "type": "tailAsk", ask: number, route: string, manifest: ProxyManifest, } | { "type": "tailSettle", ask: number, counters: ProxyCounters | null, };

/**
 * A failed call as the sender's retry and recovery read it (the classified `ProviderError`);
 * credential-shaped text in the message is redacted and nothing else of the PC leaves it.
 */
export type ProxyFailure = { outcome: ProxyOutcome, kind: ProxyErrorKind, code: string | null, status: number | null, retryAfterMs: number | null, resetAtMs: number | null, quotaScope: ProxyQuotaScope | null, reauthRequired: boolean, shouldRetry: boolean | null, textEmitted: boolean, toolDispatched: boolean, toolInputCut: boolean, delivery: ProxyDelivery, transport: ProxyFault | null, message: string, partialUsage: ProxyUsage | null, partialModel: string | null, verificationUrl: string | null, rejectedTool: string | null, accountBlocked: boolean, unsafeToRetry: boolean, quotaLimit: string | null,
/**
 * The display-only notices the failed call raised before it failed (`ProviderError::notices`).
 */
notices: Array<ProxyNotice>, quotaLimitScope?: JsonValue | null, quotaHold?: JsonValue | null, };

export type ProxyFault = { "fault": "connect", osCode: number | null, } | { "fault": "dns" } | { "fault": "reset" } | { "fault": "closed" } | { "fault": "tls" } | { "fault": "h2GoAway", code: number, } | { "fault": "h2RstStream", code: number, } | { "fault": "wsClose", code: number | null, } | { "fault": "keepaliveExpired", transport: ProxyTransportKind, } | { "fault": "truncatedStream" } | { "fault": "io", osCode: number | null, } | { "fault": "tooManyEncodings" } | { "fault": "corruptBody" };

export type ProxyHostedTool = { "kind": "webSearch", toolType: string, allowedDomains: Array<string>, userLocation: ProxyLocation | null, maxUses: number | null, contextSize: string | null, includeSources: boolean, };

export type ProxyImage = { "kind": "base64", data: string, mimeType: string, } | { "kind": "url", url: string, } | { "kind": "fileId", id: string, };

export type ProxyItemKind = "text" | "reasoning" | "tool";

export type ProxyLocation = { country: string | null, region: string | null, city: string | null, timezone: string | null, };

/**
 * The cache layout of the body a POST sends (`cache_tail::WireManifest`); digests are 64 lowercase hex digits.
 */
export type ProxyManifest = { markers: Array<ProxyMarker>,
/**
 * The prefix digest after each block, in wire order.
 */
boundaries: Array<string>,
/**
 * The index in `markers` of the marker that covers the session's transcript.
 */
tail: number | null, };

/**
 * One `cache_control` marker of the body a POST sends (`cache_tail::Marker`).
 */
export type ProxyMarker = { zone: ProxyZone, ttlMs: number,
/**
 * The ordinal of the marked block in wire order.
 */
block: number,
/**
 * The prefix digest through the marked block, 64 lowercase hex digits.
 */
digest: string, };

export type ProxyMessage = { role: ProxyRole, content: ProxyContent, cacheTier: ProxyCacheTier | null, toolCalls: Array<ProxyToolCall>, toolCallId: string | null, isError: boolean, phase: ProxyPhase | null, thinkingBlocks: JsonValue | null, assistantBlocks: JsonValue | null, nativeToolSearch: JsonValue | null, source: ProxyMessageSource | null, turnReminder: string | null, providerReplay: Array<ProxyReplay>,
/**
 * The account that served this answer, as the server kept it from the run's `accountRouting` event (Node
 * `providerMetadata.accountRouting`): the PC's pool reads it back from the history to keep the conversation on that account.
 */
accountRouting: ProxyAccountRouting | null,
/**
 * The user's words that open a turn. `source` then says `steering`, all a peer that predates this field reads: steering
 * keeps the words out of a tool result as well.
 */
prompt: boolean,
/**
 * The message a cut request ended with (`meta.sentRequestTail`): an Anthropic wire keeps what follows it out of it.
 * A peer that predates this field reads none.
 */
sentRequestTail: boolean,
/**
 * A person typed this message, as its submission recorded (`meta.transcript.typed`). A peer that predates this field
 * reads none.
 */
typed: boolean, };

export type ProxyMessageSource = "steering" | "streamCutRecovery" | "tailReminder";

/**
 * A model the PC's provider lists, with the first-response budget of its catalog entry.
 */
export type ProxyModel = { id: string, displayName: string | null,
/**
 * The row's own `name`, the label when no display name is known.
 */
name: string | null,
/**
 * A custom provider's own name for itself.
 */
providerName: string | null,
/**
 * A custom model added by hand.
 */
manual: boolean, supportsReasoningEffortUpdates: boolean | null, supportsPromptCaching: boolean | null, reasoningContentField: string | null, contextWindow: number | null,
/**
 * The largest window the listing states for the model.
 */
maxContextWindow: number | null,
/**
 * What a managed local runtime has allocated; bounds a selected window.
 */
runtimeContextWindow: number | null, maxOutputTokens: number | null,
/**
 * The row's own prices, USD per million tokens; absent when not finite.
 */
inputCostPerM: number | null, outputCostPerM: number | null, cacheReadCostPerM: number | null, cacheWriteCostPerM: number | null, supportsReasoning: boolean | null, reasoningLevels: Array<string>, defaultReasoningLevel: string | null, supportsImages: boolean | null, supportsAudioInput: boolean | null, supportsVideoInput: boolean | null, hidden: boolean, raw: JsonValue | null,
/**
 * The kind of model the listing states (`chat`, `embedding`, ...).
 */
mode: string | null,
/**
 * When the provider created the model (epoch seconds, as listed).
 */
created: number | null,
/**
 * The model a routing alias resolves to.
 */
aliasTarget: string | null,
/**
 * The wire id(s) the picker id is sent under.
 */
wire: string | { [level: string]: string } | null, picker: ProxyPicker, firstResponseBudget: ProxyBudget | null,
/**
 * The form the PC's endpoint takes the model's audio and video in; none from a PC that sends neither, `unlearned` while the PC
 * does not know it yet.
 */
mediaWire: string | null, };

/**
 * One display-only transcript notice (`StreamEvent::Notice`).
 */
export type ProxyNotice = { message: string, warn: boolean, notice?: ProxyNoticePayload | null, };

/**
 * Structured localization payload carried on a display-only notice (`NoticePayload`).
 */
export type ProxyNoticePayload = { code: string, params?: { [key in string]?: string }, detail?: string | null, };

/**
 * `RequestOptions` field for field. The connection scope and the model's output ceiling are the
 * PC's to derive, so they are not carried.
 */
export type ProxyOptions = { sessionId: string | null, effort: string | null, maxOutputTokensOverride: number | null,
/**
 * A bound that only narrows the limit the PC would send; a peer that predates it sends none.
 */
maxOutputTokensAtMost?: number | null, fast: boolean, toolChoice: string | null, verbosity: string | null, requestKind: string | null, iteration: number, promptCacheKey: string | null, promptCacheScope: string | null, xaiResponsesCacheScope: string | null, xaiApiMode?: string | null, xaiResponsesTransport?: string | null, modelParameters: JsonValue | null, thread: ProxyThread | null, parentSessionId: string | null, parallelToolCalls: boolean | null, temperature: number | null, effortProjection: ProxyEffortProjection | null, hostedTools: Array<ProxyHostedTool>, sharedCachePrefixCount: number | null, providerState: JsonValue | null,
/**
 * The server forked this request from a session (a side question) and gave it a transport scope of its own
 * (`options.transportScope`). Its string means nothing on this PC, which allocates a scope for the request and
 * releases it when the request ends.
 */
forkedTransportScope: boolean,
/**
 * Nobody waits for an answer: an empty one is not asked for again. A peer that predates this field asks again.
 */
mayEndEmpty: boolean,
/**
 * The account of this PC's roster the session's route is pinned to; a peer that predates it sends none.
 */
accountPin?: string | null, };

/**
 * How the PC's broker ended a failed send.
 */
export type ProxyOutcome = { "outcome": "provider" } | { "outcome": "exhausted" } | { "outcome": "fallback", model: string, } | { "outcome": "admission" };

/**
 * A selectable non-effort, non-fast model parameter (``ParameterOption``).
 */
export type ProxyParameterOption = { id: string, label: string, kind: string, options: Array<ProxyParameterValue>, };

/**
 * One value of a picker parameter (``ParameterValue``).
 */
export type ProxyParameterValue = { value: string, label: string, contextWindow: number | null, };

export type ProxyPart = { "type": "text", text: string, cacheControl?: JsonValue, } | { "type": "image", source: ProxyImage, } | { "type": "file", source: ProxyBinary, mimeType: string, filename: string | null, } | { "type": "document", source: ProxyDocument, title: string | null, };

export type ProxyPhase = "commentary" | "finalAnswer";

/**
 * What the model picker shows beyond limits and capabilities (``PickerFields``).
 */
export type ProxyPicker = { releaseDate: string | null, accessPrograms: Array<string> | null, modelParameterOptions: Array<ProxyParameterOption>, parameterVariants: Array<{ [key in string]?: string }>, fastEfforts: Array<string>, serviceTiers: Array<ProxyServiceTier>, additionalSpeedTiers: Array<string>, reasoningOptions: Array<ProxyReasoningOption>, customReasoning: ProxyCustomReasoning | null, tier: string | null, latest: boolean, description: string | null, defaultServiceTier: string | null, defaultModelParameters: { [key in string]?: string }, defaultFast: boolean, supportsMaxMode: boolean, };

export type ProxyProgress = "semantic" | "reasoning" | "text" | "tool";

/**
 * What a server learns of one PC provider: usable or not, and its traits.
 */
export type ProxyProviderInfo = { enabled: boolean, type?: string, name?: string, hiddenModels?: Array<string>, authState?: string, modelProxy: ProxyTraits, };

export type ProxyQuotaScope = "minute" | "day" | "plan";

/**
 * A declared effort ladder (``ReasoningOption``).
 */
export type ProxyReasoningOption = { type: string, values: Array<string>, };

export type ProxyReplay = { owner: string, items: JsonValue, };

export type ProxyRequest = { model: string, messages: Array<ProxyMessage>, tools: Array<ProxyTool>, options: ProxyOptions, };

export type ProxyRole = "system" | "user" | "assistant" | "tool" | "developer";

export type ProxyRouteContext = {
/**
 * An agent/tool session, or a send carrying tools.
 */
agent: boolean,
/**
 * A session that predates the wire table (`model-proxy-provider.mjs:193`).
 */
legacy: boolean, };

export type ProxyRouteSource = "pinned" | "override" | "catalog" | "endpoints" | "family" | "default" | "legacy" | "unknown";

export type ProxyServiceTier = { id: string, name: string, description: string, };

export type ProxyStop = { "kind": "endTurn" } | { "kind": "toolUse" } | { "kind": "maxTokens" } | { "kind": "stopSequence" } | { "kind": "contentFilter" } | { "kind": "refusal" } | { "kind": "continueTurn" } | { "kind": "other", value: string, };

/**
 * Why the owner of a session's transcript refused a POST (`cache_tail::TailRefusal`): the PC does not send it.
 */
export type ProxyTailRefusal = { "refusal": "rebuild", ticket: number, cold: ProxyCold, } | { "refusal": "skip", cold: ProxyCold, } | { "refusal": "wait", ticket: number, } | { "refusal": "stale" };

export type ProxyThread = { id: string, window: number, turn: string | null, };

export type ProxyTool = { name: string, description: string, inputSchema: JsonValue, deferLoading: boolean, };

export type ProxyToolCall = { id: string, name: string, arguments: JsonValue, nativeType: string | null, };

/**
 * The adapter traits of a PC provider its stand-in needs.
 */
export type ProxyTraits = { inputExcludesCache?: boolean, nativePdf?: boolean, consumesReadWindows?: boolean, takesImages?: boolean, firstResponseBudget?: ProxyBudget, accountPins?: boolean, };

export type ProxyTransportKind = "http1" | "http2" | "webSocket";

export type ProxyUsage = { inputTokens: number, outputTokens: number, cacheReadTokens: number, cacheWriteTokens: number, cacheWrite1hTokens: number,
/**
 * Absent when the provider reported none; an explicit 0 stays 0.
 */
reasoningTokens: number | null,
/**
 * `reasoningTokensComplete === false` on an aggregate.
 */
reasoningIncomplete: boolean, raw: JsonValue | null, costTicks: number | null, };

/**
 * The owner's answer to one [`ProxyEvent::TailAsk`].
 */
export type ProxyVerdict = { "verdict": "send", generation: number, admittedAt: number, holdsMs: number | null, } | { "verdict": "refuse", refusal: ProxyTailRefusal, };

export type ProxyWire = "chat" | "responses" | "messages" | "gemini";

export type ProxyWireRoute = { wire: ProxyWire, source: ProxyRouteSource,
/**
 * `<provider>:<wire>`.
 */
profileId: string, };

/**
 * Where a cache marker sits on the wire (`cache_tail::Zone`).
 */
export type ProxyZone = "tools" | "system" | "messages";

export type PtySize = { cols: number, rows: number, };

/**
 * One `ask_user` answer, aligned by index with the questions.
 */
export type QuestionAnswer = { selected: Array<string>, text?: string, };

/**
 * A queued input entry of a busy thread.
 */
export type QueuedId = string;

/**
 * Today's `DesktopQuotaResume`.
 */
export type QuotaResume = {
/**
 * Always `waiting`.
 */
state: string, turnKey: string, provider: string, model: string,
/**
 * Epoch milliseconds as the provider's error gave them, fractional or whole (a JS number).
 */
resetAt: number, attempts: number, };

/**
 * Params of `remoteAccess/activate`.
 */
export type RemoteAccessActivateParams = { opId: OpId, };

/**
 * Params of `remoteAccess/deliverScreenControllerKey`.
 */
export type RemoteAccessDeliverScreenControllerKeyParams = { opId: OpId, input: JsonValue, };

/**
 * Params of `remoteAccess/pairCode`.
 */
export type RemoteAccessPairCodeParams = { opId: OpId, action: string, };

/**
 * Params of `remoteAccess/pushPublicKey`.
 */
export type RemoteAccessPushPublicKeyParams = Record<string, never>;

/**
 * Params of `remoteAccess/registerNativePush`.
 */
export type RemoteAccessRegisterNativePushParams = { opId: OpId, input: JsonValue, };

/**
 * Params of `remoteAccess/registerPushSubscription`.
 */
export type RemoteAccessRegisterPushSubscriptionParams = { opId: OpId, input: JsonValue, };

/**
 * Params of `remoteAccess/removeNativePush`.
 */
export type RemoteAccessRemoveNativePushParams = { opId: OpId, token?: string, };

/**
 * Params of `remoteAccess/removePushSubscription`.
 */
export type RemoteAccessRemovePushSubscriptionParams = { opId: OpId, endpoint: string, };

/**
 * Params of `remoteAccess/resolveClaim`.
 */
export type RemoteAccessResolveClaimParams = { opId: OpId, claimId: string, approve: boolean, };

/**
 * Params of `remoteAccess/revokeClient`.
 */
export type RemoteAccessRevokeClientParams = { opId: OpId, clientId: string, };

/**
 * Params of `remoteAccess/rotate`.
 */
export type RemoteAccessRotateParams = { opId: OpId, };

/**
 * Params of `remoteAccess/setClientAlias`.
 */
export type RemoteAccessSetClientAliasParams = { opId: OpId, clientId: string, alias: string, };

/**
 * Params of `remoteAccess/setEnabled`.
 */
export type RemoteAccessSetEnabledParams = { opId: OpId, enabled: boolean, };

/**
 * Params of `remoteAccess/setName`.
 */
export type RemoteAccessSetNameParams = { opId: OpId, name: string, };

/**
 * Params of `remoteAccess/settleOwedControllerKeys`.
 */
export type RemoteAccessSettleOwedControllerKeysParams = { opId: OpId, input: JsonValue, };

/**
 * Params of `remoteAccess/state`.
 */
export type RemoteAccessStateParams = Record<string, never>;

/**
 * The features Node's relay announced to a phone in its challenge, each true when this core serves it. Node offered every flag
 * but `nativePush` always; `nativePush` only while the relay could deliver a native push (`relayNativePlatforms().length > 0`).
 */
export type RemoteCapabilities = {
/**
 * The update, trash, browser-page release, deduplicated submit, preview and pull-request calls (`remoteParity`).
 */
remoteParity: boolean,
/**
 * `remoteAccess/registerNativePush`: the relay this core's leg is on delivers native pushes.
 */
nativePush: boolean,
/**
 * The remote browser pane may send the `viewport` control.
 */
browserDrive: boolean,
/**
 * A conversation browser's tabs ride its frames and its tab controls are accepted.
 */
browserSessionTabs: boolean,
/**
 * Terminal resizes follow the size-owner claim.
 */
termSizeOwner: boolean,
/**
 * The host folder browser (`projectFs/browseDirs`).
 */
hostDirectories: boolean,
/**
 * The usage ledger's request list.
 */
usageRequests: boolean,
/**
 * Project file recovery (`projectFs/recovery`).
 */
projectRecovery: boolean,
/**
 * `autoEffort` in model selections.
 */
routeAutoEffort: boolean,
/**
 * `effortAuto` in model selections; a host offering only `routeAutoEffort` rejects that key.
 */
routeEffortAuto: boolean,
/**
 * The agent visualize panel.
 */
visualize: boolean,
/**
 * The host file download lane (`transfer/*`).
 */
fileDownloads: boolean,
/**
 * Legacy flag, always false: handoff secrets must be entered on the PC.
 */
secretInput: boolean,
/**
 * The WebRTC live view's version (Node's `REMOTE_WEBRTC_VERSION`); 0 when it is not served.
 */
browserWebrtc: number,
/**
 * A take-over's fit is honored and frames are marked.
 */
browserFit: boolean,
/**
 * Input to a page is applied one at a time in the order it arrives, and its `order` (`browser/command`) is kept, so a phone
 * sends it without waiting for each answer.
 */
browserInputOrder: boolean,
/**
 * A session terminal's tab may have any 32-bit number (`session-terminal:<id>:<n>`). A core
 * without it takes one of three digits and gives a terminal asked for under another id one of its own.
 */
terminalNumbers: boolean,
/**
 * `desktop.activityRailLayout` is written: every item of the activity rail moves. A core without it stores the pins alone, even
 * where its config still holds a layout.
 */
activityRailLayout: boolean,
/**
 * The encrypted HTTP media lane.
 */
mediaE2ee: boolean,
/**
 * `thread/approval/answer` takes `response: "instead"`, the person's own words on a secret or takeover card.
 */
approvalInstead: boolean, };

/**
 * Client notification `remote/connectionTimeline` (paired phone → core): the phone's own account of a slow reconnect (phase,
 * state and issue tokens with ms offsets), Node's `reportConnectionTimeline`. The core writes it to its log as Node's PC did
 * (`remote-relay-client-calls.ts:181-186`): the first 1500 UTF-16 units, without any character outside `[A-Za-z0-9_=@:. -]`, as
 * `[mixdog-remote-timeline] client=<the relay client id's first 8 units> <text>`, nothing when that leaves no text. Only an
 * attached relay connection is heard. No response.
 */
export type RemoteConnectionTimelineParams = { text: string, };

/**
 * A saved "Connect to another PC" host on this machine.
 */
export type RemoteHost = { id: string, name: string,
/**
 * The host's pairing link: the relay origin plus its device route.
 */
url: string, addedAt: number, lastConnectedAt: number | null,
/**
 * Whether its window is open right now (the core answers `false`; the desktop fills it).
 */
open: boolean,
/**
 * Whether the host's desktop is connected to its relay right now. Absent when the relay could not be asked.
 */
online?: boolean, };

export type RemoteHostPresenceParams = { ids: Array<string>, };

export type RemoteHostPresenceResult = { online: Array<string>,
/**
 * Hosts the relay reported offline. A host in neither list could not be asked (its relay did not answer): its state is unknown.
 */
offline: Array<string>, };

export type RemoteHostRedeemParams = { code: string, };

/**
 * The answer to `remoteHosts/redeemCode`: the saved host and the one-time proof the relay redeemed the code (it rides the
 * first claim of the host's page; it is never stored and never in a list).
 */
export type RemoteHostRedeemed = { ticket: string, id: string, name: string,
/**
 * The host's pairing link: the relay origin plus its device route.
 */
url: string, addedAt: number, lastConnectedAt: number | null,
/**
 * Whether its window is open right now (the core answers `false`; the desktop fills it).
 */
open: boolean,
/**
 * Whether the host's desktop is connected to its relay right now. Absent when the relay could not be asked.
 */
online?: boolean, };

/**
 * The `pairCode` member of the `remote` section (today's `DesktopRemotePairCode`):
 * the relay code of an open Settings → Connection screen. `remoteAccess/pairCode`
 * issues or renews it; the section carries it, `null` once it expires or is released.
 */
export type RemotePairCode = {
/**
 * Six digits, no separator.
 */
code: string,
/**
 * Epoch ms.
 */
expiresAt: number, };

/**
 * App-feed event: remote pointer position (today's `notify` remote pointer).
 */
export type RemotePointerParams = { pointer: JsonValue, };

/**
 * One thing a worktree removal left behind.
 */
export type RemovalRemnant = {
/**
 * `link`, `registry`, `cleanup` or `error`.
 */
kind: string, path?: string, name?: string, error?: string, };

/**
 * Request class (RL §4.1, SPEC §4.3): static per method, never derived at runtime.
 */
export type RequestClass = "C0" | "C1" | "C2" | "C3";

export type RequestId = string | number;

/**
 * Closed window descriptor of a thread subscription (P §6.3).
 */
export type ResumeWindow = { lastItems: number, } | { lastTurns: number, } | { none: boolean, };

/**
 * One read for every review family (DS §5.3).
 */
export type ReviewDiffGetParams = { scope: ReviewScope, threadId?: ThreadId,
/**
 * Repository working directory for `repo`.
 */
cwd?: string, checkpointId?: string,
/**
 * One file's patch.
 */
path?: string, oldPath?: string,
/**
 * Several files' patches (today's `gitReviewDiffs`).
 */
files?: Array<JsonValue>, untracked?: boolean,
/**
 * `branch` | `worktree` | … (today's `GitReviewSource`).
 */
source?: string,
/**
 * Include patches (today's `patch: true`).
 */
patch?: boolean,
/**
 * The client's review key; an unchanged review answers `{unchanged:true}`.
 */
known?: string, cursor?: string,
/**
 * Leave the patch text out of a turn review (today's `getTurnReviewDiff {summary: true}`).
 */
summary?: boolean, };

export type ReviewScope = "turn" | "session" | "repo";

/**
 * A prompt the thread can be rewound to.
 */
export type RewindTarget = {
/**
 * The canonical target: `thread/rewind`'s `itemId` takes it, and it names one occurrence (the position the
 * prompt's row carries in `meta.ext.historyPosition`). A prompt a compaction took out of the model's context is
 * a target all the same. A rewind that names a position the history no longer holds is refused; one it still
 * holds is the prompt the reader chose, whatever else moved.
 */
position: string,
/**
 * The prompt's text, as a rewind to it hands back.
 */
text: string, };

/**
 * Params of `room/continue`.
 */
export type RoomContinueParams = { opId: OpId, input: JsonValue, };

/**
 * Params of `room/create`.
 */
export type RoomCreateParams = { opId: OpId, input: JsonValue, };

/**
 * Params of `room/leave`.
 */
export type RoomLeaveParams = { opId: OpId, input: JsonValue, };

export type RoomLimit = "rounds" | "messages" | "usage";

/**
 * The payload of a group-room line (`normalizeRoomRow`, the row's `room`).
 */
export type RoomLine = { kind: RoomRowKind, at?: number,
/**
 * The member id of a speech or pass.
 */
speaker?: string,
/**
 * The member's display name.
 */
name?: string,
/**
 * A user line another session sent: its sender session, the sending bot and its name.
 */
fromSession?: string, fromAgent?: string, fromName?: string,
/**
 * Addressee ids and their names, index for index.
 */
to: Array<string>, toName: Array<string>, failed?: boolean,
/**
 * The members a collapsed run of failed passes names.
 */
names: Array<string>, reason?: string, limit?: RoomLimit, usage?: RoomUsage, rounds?: number, messages?: number, tools: Array<RoomTool>, parts: Array<RoomPart>, };

/**
 * A stored file reference of a room line (`parts`).
 */
export type RoomPart = { type: AttachmentKind, attachmentRef: string,
/**
 * `paste` | `file`, for a text part.
 */
textKind?: string, mimeType?: string, filename?: string, sizeBytes?: number, };

/**
 * Params of `room/remove`.
 */
export type RoomRemoveParams = { opId: OpId, input: JsonValue, };

/**
 * Params of `room/reset`.
 */
export type RoomResetParams = { opId: OpId, input: JsonValue, };

export type RoomRowKind = "user" | "speech" | "pass" | "cap" | "stopped" | "interrupted";

/**
 * Params of `room/send`: `input` is `{ threadId, prompt, options }`, the room log and the turn input `turn/start` takes.
 */
export type RoomSendParams = { opId: OpId, input: JsonValue, };

/**
 * A tool a member used in its turn, as the speech line summarises it.
 */
export type RoomTool = { name: string, summary: string, };

/**
 * Params of `room/update`.
 */
export type RoomUpdateParams = { opId: OpId, input: JsonValue, };

/**
 * The usage limit a `cap` line stopped at.
 */
export type RoomUsage = { kind: string, provider: string, model: string, resetAt: number | null, };

/**
 * Params of `route/set`.
 */
export type RouteSetParams = { opId: OpId, threadId?: ThreadId, agentId?: string, route: JsonValue, };

export type RoutineKind = "schedule" | "webhook";

/**
 * The routine fire a turn delivered (`routineTrigger`): painted as its marker row.
 */
export type RoutineTrigger = { kind: RoutineKind, name: string, event?: string, };

/**
 * Closed reason why a schedule's cron expression was refused (`SCHEDULE_CRON_INVALID`).
 */
export type ScheduleCronInvalidReason = "fieldCount";

/**
 * Kinds of scoped feeds; the feed id is `<kind>:<key>` (`ports` and `connections` have no key).
 */
export type ScopedFeedKind = "fs" | "search" | "process" | "login" | "git" | "lsp" | "media" | "ports" | "connections";

/**
 * Params of `browser/screenDisplays` (a granted phone's request, Node's
 * `browserRemoteScreenDisplays`) and of `host/screen/displays` (core → host): none. Both answer
 * `RemoteScreenDisplaySummary[]` (`apps/desktop/src/shared/remote-webrtc.ts`), unchanged.
 */
export type ScreenDisplaysParams = Record<string, never>;

/**
 * Params of `host/screen/indicator` (core to desktop): one session's place on the pill. `screen_id` names the session (one per
 * display) and is the key of its later `update` and `hide`; `client_label` and `controlling` are absent on `hide`.
 */
export type ScreenIndicatorParams = { state: ScreenIndicatorState, screenId: string,
/**
 * The phone's name, shown as the pill's tooltip.
 */
clientLabel?: string, controlling?: boolean, };

/**
 * The answer of `host/screen/indicator`: nothing.
 */
export type ScreenIndicatorResult = Record<string, never>;

/**
 * What the pill does for one session.
 */
export type ScreenIndicatorState = "show" | "update" | "hide";

/**
 * Params of `host/screen/indicator/stop` (desktop to core): the pill's Stop was pressed for the session of `screen_id`.
 */
export type ScreenIndicatorStopParams = { screenId: string, };

export type SearchCompletedParams = { sessionId: SearchSessionId, query: string, };

/**
 * Client-chosen fuzzy file search session id.
 */
export type SearchSessionId = string;

/**
 * Params of `search/start`.
 */
export type SearchStartParams = { sessionId: SearchSessionId, roots: Array<string>, limit?: number, includeIgnored?: boolean, includeDirectories?: boolean, consumer?: string, };

/**
 * Params of `search/stop`.
 */
export type SearchStopParams = { sessionId: SearchSessionId, };

/**
 * Params of `search/update`.
 */
export type SearchUpdateParams = { sessionId: SearchSessionId, query: string, };

export type SearchUpdatedParams = { sessionId: SearchSessionId, query: string, files: Array<JsonValue>, };

/**
 * Every section name. The registry is closed: adding one is a contract change.
 */
export type SectionName = "config" | "projects" | "agentPool" | "agents" | "botOrder" | "presets" | "modelCatalog" | "workflows" | "webSearch" | "toolModules" | "providerSetup" | "providerAccounts" | "usage" | "hostShellJobs" | "shellPrompts" | "terminalActivity" | "terminalTabs" | "remote" | "notice" | "update" | "hostState" | "computer" | "approvalInbox" | "core" | "coreHealth" | "migration" | "catalogIndex" | "reviewDiff" | "gitStatus" | "lspStatus" | "lspDiagnostics" | "mediaJobs" | "ports" | "connections";

/**
 * The change of a section whose value is a list of objects, told as its rows. It applies to the value of revision `base` alone:
 * a client that holds another one takes nothing of it and attaches the feed again for the whole value.
 */
export type SectionPatch = { base: number,
/**
 * The new list, each row as its index in the base list, `null` for a new one. Absent: the base list's rows in their order.
 */
order?: Array<number | null>,
/**
 * The rows that changed, and every new one.
 */
rows: Array<SectionRowPatch>, };

/**
 * One row of a [`SectionPatch`].
 */
export type SectionRowPatch = {
/**
 * Its index in the new list.
 */
at: number,
/**
 * The members that changed, each whole; a new row's every member.
 */
set: { [key in string]?: JsonValue },
/**
 * The members the row no longer has.
 */
unset?: Array<string>, };

/**
 * Value above `INLINE_MAX` is replaced by a stub; the client pages the detail
 * with the section's list method.
 */
export type SectionStub = { count: number,
/**
 * Always `true`.
 */
stub: boolean, };

/**
 * Params of every section notification:
 * `{"section", "key", "revision", "value"}` or `{…, "removed": true}` or
 * `{…, "stub": {count, stub:true}}` or `{…, "patch": {base, …}}`. Exactly one of `value`, `removed`, `stub`, `patch`.
 * The client keeps `(section,key)` iff `revision` is greater than the stored one.
 */
export type SectionUpdate = { section: SectionName, key?: string,
/**
 * Per `(section,key)`, strictly increasing.
 */
revision: number, value?: JsonValue, removed?: boolean, stub?: SectionStub,
/**
 * Only to a connection that announced `sectionPatches` at initialize, and never in a snapshot.
 */
patch?: SectionPatch, };

/**
 * Core capabilities (D6: office and JS skills are unavailable without Node).
 */
export type ServerCapabilities = { office: CapabilityState, jsSkills: CapabilityState, browser: CapabilityState, computer: CapabilityState, voice: CapabilityState,
/**
 * What a paired phone may use: Node's relay challenge flags (`remote-relay-client-lifecycle.ts:117-151` at b6f10295a).
 * Absent from a core that predates it; read that as every flag off.
 */
remote: RemoteCapabilities,
/**
 * The version of the window method table the server holds a window-scoped connection to (`boundary::window_scope`); 0 from a core that has none.
 */
windowScope: number, };

export type ServerNotification = { "method": "thread/snapshot", "params": ThreadSnapshotParams } | { "method": "thread/closed", "params": ThreadIdParams } | { "method": "thread/status/changed", "params": ThreadStatusChangedParams } | { "method": "thread/stage/updated", "params": ThreadStageUpdatedParams } | { "method": "thread/name/updated", "params": ThreadNameUpdatedParams } | { "method": "thread/tokenUsage/updated", "params": TokenUsageUpdatedParams } | { "method": "thread/goal/updated", "params": ThreadValueParams } | { "method": "thread/goal/cleared", "params": ThreadIdParams } | { "method": "thread/queue/changed", "params": ThreadQueueChangedParams } | { "method": "turn/started", "params": TurnNotificationParams } | { "method": "turn/completed", "params": TurnNotificationParams } | { "method": "thread/notification", "params": ThreadNotificationParams } | { "method": "thread/modelRequest/updated", "params": ModelRequestUpdatedParams } | { "method": "thread/toolBatch/updated", "params": ToolBatchUpdatedParams } | { "method": "item/started", "params": ItemNotificationParams } | { "method": "item/completed", "params": ItemNotificationParams } | { "method": "item/agentMessage/delta", "params": ItemDeltaParams } | { "method": "item/reasoning/textDelta", "params": ItemDeltaParams } | { "method": "item/reasoning/summaryTextDelta", "params": ItemDeltaParams } | { "method": "thread/historyReset", "params": ThreadHistoryResetParams } | { "method": "thread/transcript/changed", "params": ThreadTranscriptChangedParams } | { "method": "thread/window/changed", "params": ThreadWindowChangedParams } | { "method": "thread/frame", "params": ThreadFrameParams } | { "method": "thread/runtime/updated", "params": ThreadSectionParams<ThreadRuntime> } | { "method": "thread/route/updated", "params": ThreadSectionParams<ThreadRoute> } | { "method": "thread/context/updated", "params": ThreadSectionParams<ThreadContext> } | { "method": "thread/todo/updated", "params": ThreadSectionParams<JsonValue | null> } | { "method": "thread/quotaResume/updated", "params": ThreadSectionParams<QuotaResume | null> } | { "method": "thread/agents/updated", "params": ThreadSectionParams<ThreadAgents> } | { "method": "thread/shellJobs/updated", "params": ThreadSectionParams<JsonValue> } | { "method": "thread/workflow/updated", "params": ThreadSectionParams<ThreadWorkflow> } | { "method": "thread/workspace/updated", "params": ThreadSectionParams<JsonValue | null> } | { "method": "thread/approvals/updated", "params": ThreadSectionParams<ThreadApprovals> } | { "method": "thread/promptRestore", "params": ThreadSectionParams<PromptRestore | null> } | { "method": "thread/pendingUndo/updated", "params": ThreadSectionParams<PendingUndoState | null> } | { "method": "thread/undoScope/updated", "params": ThreadSectionParams<string> } | { "method": "thread/damage/updated", "params": ThreadSectionParams<ThreadDamage | null> } | { "method": "thread/providerAccount/changed", "params": ThreadSectionParams<ProviderAccountChange | null> } | { "method": "thread/promptHistory/updated", "params": ThreadSectionParams<PromptHistoryChange> } | { "method": "thread/remote/updated", "params": ThreadSectionParams<boolean> } | { "method": "thread/setupUiRequest/updated", "params": ThreadSectionParams<SetupUiRequest | null> } | { "method": "thread/roomView/updated", "params": ThreadSectionParams<ThreadRoomView | null> } | { "method": "error", "params": ErrorNotificationParams } | { "method": "serverRequest/resolved", "params": ServerRequestResolvedParams } | { "method": "host/notification/show", "params": HostNotificationShowParams } | { "method": "host/notification/close", "params": HostNotificationCloseParams } | { "method": "host/browser/viewFrames", "params": HostBrowserViewFramesParams } | { "method": "host/browser/lease/release", "params": HostBrowserLeaseReleaseParams } | { "method": "browser/webrtcSignal", "params": BrowserWebrtcSignalParams } | { "method": "browser/frame", "params": BrowserFrameParams } | { "method": "visualize/changed", "params": VisualizeChangedParams } | { "method": "modelProxy/run/event", "params": ModelProxyRunEventParams } | { "method": "model/proxy/cancel", "params": ModelProxyCancelParams } | { "method": "model/proxy/tail", "params": ModelProxyTailParams } | { "method": "connections/ssh/askpass", "params": SshAskpass } | { "method": "connections/ssh/progress", "params": SshProgress } | { "method": "connections/ssh/cleanupProgress", "params": SshCleanupProgressParams } | { "method": "connections/ssh/serverLoginUpdated", "params": SshServerLoginUpdatedParams } | { "method": "connections/notice", "params": ConnectionsNoticeParams } | { "method": "connections/signIn", "params": ConnectionsSignInParams } | { "method": "setup/hostRequest", "params": SetupHostRequestParams } | { "method": "voice/transcription/progress", "params": VoiceTranscriptionProgressParams } | { "method": "app/snapshot", "params": AppSnapshotParams } | { "method": "thread/started", "params": ThreadStartedParams } | { "method": "thread/summary/updated", "params": ThreadSummaryUpdatedParams } | { "method": "thread/deleted", "params": ThreadIdParams } | { "method": "thread/unlisted", "params": ThreadIdParams } | { "method": "thread/archived", "params": ThreadIdParams } | { "method": "thread/unarchived", "params": ThreadIdParams } | { "method": "warning", "params": WarningParams } | { "method": "configWarning", "params": WarningParams } | { "method": "ui/openRequested", "params": UiOpenRequestedParams } | { "method": "ui/settings/changed", "params": UiSettingsChangedParams } | { "method": "ui/providerModels/changed", "params": UiProviderModelsChangedParams } | { "method": "ui/relayPayloadRefused", "params": UiRelayPayloadRefusedParams } | { "method": "import/progress/updated", "params": ImportProgressUpdatedParams } | { "method": "storage/clean/updated", "params": StorageCleanUpdatedParams } | { "method": "storage/summary/updated", "params": StorageSummaryUpdatedParams } | { "method": "desktopPet/state/changed", "params": DesktopPetStateChangedParams } | { "method": "remote/pointer", "params": RemotePointerParams } | { "method": "core/drain", "params": CoreDrainParams } | { "method": "config/updated", "params": SectionUpdate } | { "method": "project/updated", "params": SectionUpdate } | { "method": "agent/pool/updated", "params": SectionUpdate } | { "method": "agent/list/updated", "params": SectionUpdate } | { "method": "agent/botOrder/updated", "params": SectionUpdate } | { "method": "model/presets/updated", "params": SectionUpdate } | { "method": "model/catalog/updated", "params": SectionUpdate } | { "method": "workflow/list/updated", "params": SectionUpdate } | { "method": "webSearch/updated", "params": SectionUpdate } | { "method": "toolModules/updated", "params": SectionUpdate } | { "method": "account/updated", "params": SectionUpdate } | { "method": "usage/updated", "params": SectionUpdate } | { "method": "shellJobs/host/updated", "params": SectionUpdate } | { "method": "shell/prompts/updated", "params": SectionUpdate } | { "method": "terminal/activity/updated", "params": SectionUpdate } | { "method": "terminal/tabs/updated", "params": SectionUpdate } | { "method": "remote/state/updated", "params": SectionUpdate } | { "method": "notice/updated", "params": SectionUpdate } | { "method": "update/status/updated", "params": SectionUpdate } | { "method": "host/state/updated", "params": SectionUpdate } | { "method": "computer/updated", "params": SectionUpdate } | { "method": "approval/inbox/updated", "params": SectionUpdate } | { "method": "core/state/updated", "params": SectionUpdate } | { "method": "core/health/updated", "params": SectionUpdate } | { "method": "migration/progress", "params": SectionUpdate } | { "method": "catalog/index/updated", "params": SectionUpdate } | { "method": "review/diff/updated", "params": SectionUpdate } | { "method": "feed/snapshot", "params": FeedSnapshotParams } | { "method": "fs/changed", "params": FsChangedParams } | { "method": "search/updated", "params": SearchUpdatedParams } | { "method": "search/completed", "params": SearchCompletedParams } | { "method": "process/outputDelta", "params": ProcessOutputDeltaParams } | { "method": "process/exited", "params": ProcessExitedParams } | { "method": "login/updated", "params": LoginUpdatedParams } | { "method": "git/status/updated", "params": SectionUpdate } | { "method": "lsp/status/updated", "params": SectionUpdate } | { "method": "lsp/diagnostics/updated", "params": SectionUpdate } | { "method": "media/job/updated", "params": SectionUpdate } | { "method": "system/ports/updated", "params": SectionUpdate } | { "method": "connections/updated", "params": SectionUpdate };

/**
 * One port something listens on, on the server.
 */
export type ServerPort = { port: number,
/**
 * Where it listens: `0.0.0.0`, `127.0.0.1`, `::`, `::1` (several, joined).
 */
addresses: Array<string>,
/**
 * The owning process, when the server lets the daemon read it.
 */
process?: string, pid?: number, };

export type ServerPortsView = {
/**
 * `null`: the last scan failed (see `scanError`) or none ran yet.
 */
detected: Array<ServerPort> | null, scanError?: string, forwards: Array<PortForward>,
/**
 * Ports that started listening after the panel first looked: offered for forwarding, never forwarded on their own.
 */
suggested: Array<number>, };

/**
 * Request from the core to a client.
 */
export type ServerRequest = { "method": "item/tool/requestApproval", id: RequestId, params: ToolApprovalRequestParams, } | { "method": "item/tool/requestUserInput", id: RequestId, params: UserInputRequestParams, } | { "method": "item/permissions/requestApproval", id: RequestId, params: PermissionsRequestParams, } | { "method": "item/browser/requestApproval", id: RequestId, params: BrowserApprovalRequestParams, } | { "method": "item/computer/requestApproval", id: RequestId, params: ComputerApprovalRequestParams, } | { "method": "host/browser/command", id: RequestId, params: HostCommandParams, } | { "method": "host/browser/liveControl", id: RequestId, params: HostBrowserLiveControlParams, } | { "method": "host/browser/pages/resolve", id: RequestId, params: HostBrowserPagesResolveParams, } | { "method": "host/browser/pages/list", id: RequestId, params: HostBrowserPagesListParams, } | { "method": "host/browser/pages/close", id: RequestId, params: HostBrowserPagesCloseParams, } | { "method": "host/browser/pages/surface", id: RequestId, params: HostBrowserPagesSurfaceParams, } | { "method": "host/browser/page/navigate", id: RequestId, params: HostBrowserPageNavigateParams, } | { "method": "host/browser/page/stop", id: RequestId, params: HostBrowserPageStopParams, } | { "method": "host/browser/page/eval", id: RequestId, params: HostBrowserPageEvalParams, } | { "method": "host/browser/page/read", id: RequestId, params: HostBrowserPageReadParams, } | { "method": "host/browser/page/renderCheckpoint", id: RequestId, params: HostBrowserPageRenderCheckpointParams, } | { "method": "host/browser/page/domQuiet", id: RequestId, params: HostBrowserPageDomQuietParams, } | { "method": "host/browser/page/dialog/answer", id: RequestId, params: HostBrowserPageDialogAnswerParams, } | { "method": "host/browser/page/sync", id: RequestId, params: HostBrowserPageSyncParams, } | { "method": "host/browser/snapshot", id: RequestId, params: HostBrowserSnapshotParams, } | { "method": "host/browser/revision", id: RequestId, params: HostBrowserRevisionParams, } | { "method": "host/browser/ref/call", id: RequestId, params: HostBrowserRefCallParams, } | { "method": "host/browser/ref/mint", id: RequestId, params: HostBrowserRefMintParams, } | { "method": "host/browser/input/batch", id: RequestId, params: HostBrowserInputBatchParams, } | { "method": "host/browser/screenshot", id: RequestId, params: HostBrowserScreenshotParams, } | { "method": "host/browser/cdp/send", id: RequestId, params: HostBrowserCdpSendParams, } | { "method": "host/browser/cookies", id: RequestId, params: HostBrowserCookiesParams, } | { "method": "host/browser/storage", id: RequestId, params: HostBrowserStorageParams, } | { "method": "host/browser/initScripts", id: RequestId, params: HostBrowserInitScriptsParams, } | { "method": "host/browser/intercept", id: RequestId, params: HostBrowserInterceptParams, } | { "method": "host/browser/performance", id: RequestId, params: HostBrowserPerformanceParams, } | { "method": "host/browser/emulation", id: RequestId, params: HostBrowserEmulationParams, } | { "method": "host/browser/downloads", id: RequestId, params: HostBrowserDownloadsParams, } | { "method": "host/browser/upload", id: RequestId, params: HostBrowserUploadParams, } | { "method": "host/browser/upload/receiver", id: RequestId, params: HostBrowserUploadReceiverParams, } | { "method": "host/browser/signIn", id: RequestId, params: HostBrowserSignInParams, } | { "method": "host/browser/credentials/fill", id: RequestId, params: HostBrowserCredentialsFillParams, } | { "method": "host/browser/turn", id: RequestId, params: HostBrowserTurnParams, } | { "method": "host/screen/indicator", id: RequestId, params: ScreenIndicatorParams, } | { "method": "host/computer/capture", id: RequestId, params: HostComputerCaptureParams, } | { "method": "host/computer/displays", id: RequestId, params: HostComputerDisplaysParams, } | { "method": "host/computer/foregroundLease", id: RequestId, params: HostComputerForegroundLeaseParams, } | { "method": "host/computer/internalWindows", id: RequestId, params: HostComputerInternalWindowsParams, } | { "method": "host/computer/pointerFeedback", id: RequestId, params: HostComputerPointerFeedbackParams, } | { "method": "host/computer/pixels", id: RequestId, params: HostComputerPixelsParams, } | { "method": "host/computer/appWindows", id: RequestId, params: HostComputerAppWindowsParams, } | { "method": "host/computer/appInput", id: RequestId, params: HostComputerAppInputParams, } | { "method": "host/computer/cursorPrepare", id: RequestId, params: HostComputerCursorPrepareParams, } | { "method": "host/computer/permissions", id: RequestId, params: HostComputerPermissionsParams, } | { "method": "host/computer/processFate", id: RequestId, params: HostComputerProcessFateParams, } | { "method": "host/computer/revokeScopes", id: RequestId, params: HostComputerRevokeScopesParams, } | { "method": "host/computer/command", id: RequestId, params: HostComputerCommandParams, } | { "method": "host/visualize/command", id: RequestId, params: HostVisualizeCommandParams, } | { "method": "host/systemProxy/resolve", id: RequestId, params: HostSystemProxyResolveParams, } | { "method": "host/notification/status", id: RequestId, params: HostNotificationStatusParams, } | { "method": "host/update/command", id: RequestId, params: HostUpdateCommandParams, } | { "method": "host/capture/fileSnapshot", id: RequestId, params: HostFileSnapshotParams, } | { "method": "host/files/trashItem", id: RequestId, params: HostFilesTrashItemParams, } | { "method": "host/window/open", id: RequestId, params: HostWindowOpenParams, } | { "method": "host/window/close", id: RequestId, params: HostWindowCloseParams, } | { "method": "host/window/focus", id: RequestId, params: HostWindowFocusParams, } | { "method": "model/proxy/execute", id: RequestId, params: ModelProxyExecuteParams, };

/**
 * To every eligible connection, losers included (P §8.4 step 4); to the claimant alone, with an empty threadId and resolution cancelled, for a `host/*` request the core stopped waiting for without its answer (DS §12).
 */
export type ServerRequestResolvedParams = { threadId: ThreadId, requestId: RequestId, resolution: ApprovalResolution, };

export type ServerRestorePhase = "connect" | "check" | "install" | "start" | "ready" | "failed";

/**
 * Startup reopening of the server windows open at the last quit, shown in this PC's window.
 */
export type ServerRestoreProgress = { id: string, name: string, phase: ServerRestorePhase, message?: string, };

/**
 * Node's `TOOL_MODES`.
 */
export type SessionToolMode = "full" | "readonly" | "lead";

/**
 * Node's `SettingsChange.scope` (shared/settings-changed.ts `SETTINGS_SCOPES`).
 */
export type SettingsScope = "desktop" | "git" | "permissions" | "notifications" | "agent";

/**
 * `setup/declined`, from a Desktop window: it was told the setup change `id` (its conversation's `setupUiRequest`) but does
 * not show that conversation, so it will not claim it. The core answers the change once every window it told has declined
 * or closed. A page to open is declined the same way, from a paired phone too.
 */
export type SetupDeclinedParams = { id: string, };

/**
 * `setup/hostRequest`, to each Desktop window's own socket and never to a paired phone: a setup `status` read of the
 * Desktop host's own state, which any of those windows may claim (`config/claimSetupRequest`) until its claim window ends.
 * With `open`, to the apps that show its conversation, a paired phone included: the page the first that claims it opens, and
 * completes with `{ result: { opened } }`; one that does not show the conversation answers `setup/declined`.
 */
export type SetupHostRequestParams = { id: string, open?: SetupOpenPage, };

/**
 * The page `target` (a setup `open` target) for the person who has the conversation `thread_id` on screen.
 */
export type SetupOpenPage = { threadId: ThreadId, target: string, };

/**
 * The setup tool's desktop request waiting for a window to claim it (Node's session store
 * `setupUiRequest`): its id, and when the thread took it.
 */
export type SetupUiRequest = { id: string, at: number, };

/**
 * Result of `stats/getSharedStats`.
 */
export type SharedStats = { sharing: StatsSharing,
/**
 * The published figures as the server signed them (`kind: "mixdog-stats"`; the shape is that of the server's `sample/`).
 * Absent while there are none.
 */
figures?: unknown,
/**
 * When the server last said that `figures` are the newest.
 */
checkedAt?: number,
/**
 * The server could not be asked now; `figures`, if any, are the ones kept.
 */
unreachable: boolean, };

export type SharedStatsQuery = {
/**
 * Days the figures cover up to today: 1, 7 or 30. Without it and `day` only `sharing` is answered and nothing is fetched.
 */
period?: number,
/**
 * The day before today the figures are about, `YYYY-MM-DD`, in place of a period.
 */
day?: string,
/**
 * Answers with the figures kept and asks the server nothing; otherwise it is asked for the newest each time.
 */
held: boolean, };

/**
 * One question a command waits on.
 */
export type ShellPrompt = {
/**
 * Names this one asking: the command's next question has another, and a reply to an old one is refused.
 */
promptId: string,
/**
 * The conversation that shows the card: a sub-agent's command asks in its owner's.
 */
threadId: ThreadId,
/**
 * The thread whose agent runs the command, when it is another.
 */
originThreadId?: ThreadId,
/**
 * The background task id the command has or would get (`thread/backgroundTerminals/output` reads its output).
 */
taskId: string,
/**
 * What the agent says the command does, in the user's language, when its call said it.
 */
description?: string, command: string, cwd: string,
/**
 * The program's own words, the line its cursor stands on.
 */
question: string,
/**
 * The last line the program wrote between the previous answer and this question ("wrong password").
 */
reply?: string, kind: ShellPromptKind, certainty: ShellPromptCertainty,
/**
 * `false`: an ordinary command found waiting. It takes no answer and is only stopped or, with `canRunInteractively`, run again.
 */
interactive: boolean, canRunInteractively: boolean, askedAt: number, };

export type ShellPromptActParams = { promptId: string, action: ShellPromptAction, };

export type ShellPromptAction = "dismiss" | "stop" | "runInteractively";

/**
 * `shell/prompt/answer`: one line for a prompt that is no secret.
 */
export type ShellPromptAnswerParams = { promptId: string, text: string, };

/**
 * How surely the command asks.
 */
export type ShellPromptCertainty = "asked" | "maybe";

export type ShellPromptEndReason = "answered" | "dismissed" | "stopped" | "runInteractively" | "withdrawn";

export type ShellPromptEnded = { promptId: string, reason: ShellPromptEndReason,
/**
 * The device whose reply ended it.
 */
device?: string, };

export type ShellPromptKind = "yesNo" | "text" | "password" | "code" | "key";

export type ShellPromptOutcome = "accepted" | "ended" | "gone";

/**
 * `shell/prompt/provideSecret`: the private answer. A `password` or `code` prompt takes no other, and every other `interactive`
 * prompt takes it too (a person may know that a question is one the core did not take for a secret). It goes to the command alone.
 */
export type ShellPromptProvideSecretParams = { promptId: string, secret: string, };

/**
 * What became of a reply to a prompt.
 */
export type ShellPromptReplyResponse = { outcome: ShellPromptOutcome, ended?: ShellPromptEnded, };

/**
 * The value of section `shellPrompts`: every open prompt of the core, in the order they were asked.
 */
export type ShellPrompts = { prompts: Array<ShellPrompt>,
/**
 * The prompt that ended last.
 */
lastEnded?: ShellPromptEnded, };

/**
 * Params of `skills/addSkill`.
 */
export type SkillsAddSkillParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `skills/getDisabledSkills`.
 */
export type SkillsGetDisabledSkillsParams = { threadId?: ThreadId, };

/**
 * Params of `skills/reloadSkills`.
 */
export type SkillsReloadSkillsParams = { opId: OpId, threadId?: ThreadId, };

/**
 * Params of `skills/removeSkill`.
 */
export type SkillsRemoveSkillParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `skills/saveSkill`.
 */
export type SkillsSaveSkillParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `skills/setDisabledSkills`.
 */
export type SkillsSetDisabledSkillsParams = { opId: OpId, threadId?: ThreadId, names: Array<string>, };

/**
 * Params of `skills/setSkillEnabled`.
 */
export type SkillsSetSkillEnabledParams = { opId: OpId, threadId?: ThreadId,
/**
 * A `skillsStatus` row's `key` (`<sourceKey>:<name>`, e.g. `plugin:acme:setup`): that source's skill alone is switched.
 */
key: string, enabled: boolean, };

/**
 * Params of `skills/skillContent`.
 */
export type SkillsSkillContentParams = { threadId?: ThreadId,
/**
 * A skill name, or a `skillsStatus` row's `key` (`<sourceKey>:<name>`, e.g. `plugin:acme:setup`) for that source's skill.
 */
name: string, };

/**
 * Params of `skills/skillsStatus`.
 */
export type SkillsSkillsStatusParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * One fallback route skipped before a turn failed.
 */
export type SkippedFallback = { route: string, provider: string, providerName: string, model: string, reason: string, };

/**
 * The grant a positioned snapshot installs. Its `windowVersion` is at least the snapshot's feed seq and above every
 * version the subscription held before: a subscription's window version never repeats.
 *
 * It is the whole truth from the snapshot on, on a first attach, a reconnect and a lag recovery alike: every range
 * id from before is void and every row held under one is dropped, whatever the subscription had asked for. The
 * core keeps no demand across a snapshot; a client that still wants an older range asks again with
 * `thread/window/set` from this `windowVersion`, and until `thread/window/changed` grants it no change in that range
 * reaches it.
 *
 * `ranges` names `tail` when the snapshot carries stored records, and `added` holds exactly those: the newest stored
 * records, whole, as a page of them reads. With `followTail` and no range, the first record the subscription is sent
 * makes the range `tail`.
 */
export type SnapshotWindow = { windowVersion: number, lineage: number, ranges: Array<WindowRange>, added: Array<WindowAdded>, followTail: boolean, };

export type SortDirection = "asc" | "desc";

export type SshAgentState = "running" | "empty" | "stopped" | "disabled" | "missing" | "unknown";

/**
 * State of the ssh-agent on this PC, for the login guidance.
 */
export type SshAgentStatus = { state: SshAgentState,
/**
 * Commands that bring the agent up and load a key, when there is something to run.
 */
command?: string, };

/**
 * A question from ssh (passphrase, password, one-time code) for the user; `close` withdraws it.
 */
export type SshAskpass = {
/**
 * The connect attempt or cleanup the question belongs to.
 */
attemptId: string, requestId: string, kind: SshAskpassKind,
/**
 * The server the question comes from, shown above text the server supplied.
 */
host?: string,
/**
 * The prompt exactly as ssh printed it.
 */
prompt: string,
/**
 * The previous answer was refused.
 */
retry: boolean, timeoutMs: number, };

export type SshAskpassKind = "passphrase" | "password" | "otp" | "other" | "close";

/**
 * `connections/ssh/askpassReply`; `secret: null` cancels the question. At most 4096 characters.
 */
export type SshAskpassReplyParams = { attemptId: string, requestId: string, secret: string | null, };

/**
 * `connections/ssh/cancel`.
 */
export type SshCancelParams = { attemptId: string, };

/**
 * `{ ok: true, hosts, detail?, forget? }` of a cleanup.
 */
export type SshCleanupDone = { ok: true, hosts: Array<SshHost>, detail?: string, detailNotice?: SshMessage,
/**
 * Present when the request asked to forget the server: how that went on this PC.
 */
forget?: SshLocalForget, };

export type SshCleanupParams = {
/**
 * The saved server to clean up; empty when `target` names a server that was never saved.
 */
id: string,
/**
 * A server that is not saved (a first connection that failed): the `user@host[:port]` the connect dialog was given. Used when
 * `id` is empty; the request's `forget` is then meaningless and ignored.
 */
target?: string | null, request: SshCleanupRequest, };

export type SshCleanupPhase = "connect" | "stop" | "remove" | "done";

/**
 * `connections/ssh/cleanupProgress`: the progress with the saved server it is for.
 */
export type SshCleanupProgressParams = { id: string, operationId: string, phase: SshCleanupPhase, detail?: string, detailNotice?: SshMessage, };

export type SshCleanupRequest = {
/**
 * The window's own id for this run; its questions arrive with it as `attemptId`.
 */
operationId: string,
/**
 * Also delete the server's work history.
 */
removeUserData: boolean,
/**
 * Forget the saved entry afterwards.
 */
forget: boolean, };

export type SshCleanupResult = SshCleanupDone | SshFailed;

/**
 * A `Host` alias of this PC's `~/.ssh/config`; `detail` is `user@host[:port]`.
 */
export type SshConfigHost = { alias: string, detail: string, };

/**
 * What `ssh -G` resolves the address to.
 */
export type SshConfigSummary = { hostName: string, user: string | null, port: number, proxyJump: string | null,
/**
 * A ProxyCommand is configured (its text is not shown).
 */
proxyCommand: boolean,
/**
 * Only when Mixdog could not set them aside: the Local/Remote/DynamicForward lines of the user's ssh config that apply while connected.
 */
forwards?: Array<string>, };

/**
 * `{ ok: true, host }` of a connect.
 */
export type SshConnectOk = { ok: true, host: SshHost, };

export type SshConnectParams = { attemptId: string, request: SshConnectRequest, };

export type SshConnectRequest = {
/**
 * From `connections/ssh/inspect`; also pairs the progress notifications with this call.
 */
attemptId: string,
/**
 * The user confirmed the fingerprint the inspection reported: save that key first.
 */
trustHostKey?: boolean,
/**
 * Replace the changed key: the server name typed to confirm (must equal the name `check.host` showed).
 */
replaceHostKey?: string,
/**
 * The user accepted the forwards listed in the inspection summary.
 */
acceptForwards?: boolean,
/**
 * Entered in the connect dialog's advanced options: used for this attempt and saved with the server.
 */
settings?: SshConnectSettings,
/**
 * Stop whatever daemon runs on the server and start this app's (after the user confirmed).
 */
forceRestart?: boolean, };

export type SshConnectResult = SshConnectOk | SshFailed;

/**
 * The settings a connect dialog's advanced options carry (`Pick<SshHostSettings, 'identityFile' | 'remoteCwd'>`).
 */
export type SshConnectSettings = { identityFile?: string, remoteCwd?: string, };

/**
 * Where an API key's effective value comes from on the server: its OS keychain, its private secrets file (no keychain
 * provider), or an environment variable (which wins over both).
 */
export type SshCredentialSource = "keychain" | "private-file" | "environment";

/**
 * `connections/ssh/diagnosticsLog`, `diagnosticsCopy`, `serverLog`: `ref` is a saved server's id or an address; a server
 * window always gets its own server.
 */
export type SshDiagnosticsRefParams = { ref: string, };

/**
 * The text to copy for a bug report (`connections/ssh/diagnosticsCopy`).
 */
export type SshDiagnosticsText = { text: string, };

/**
 * `{ ok: false, failure }` of a connect or a cleanup.
 */
export type SshFailed = { ok: false, failure: SshFailure, };

/**
 * A failure with the code behind its view.
 */
export type SshFailure = {
/**
 * The words of the failure by code, in the interface language; the kind's `message` is their English fallback.
 */
notice?: SshMessage,
/**
 * The error code behind the view (a bootstrap code such as `install-failed`, or the view's own name); shown in the details line.
 */
code?: string, } & ({ "kind": "host-key-changed", previous?: string, current?: string, } | { "kind": "host-key-revoked" } | { "kind": "host-key-next" } | { "kind": "auth", keygen: string, register: string, agent?: SshAgentStatus, } | { "kind": "ssh-missing", command: string | null, } | { "kind": "unsupported-platform", message: string, } | { "kind": "install-failed", message: string, } | { "kind": "install-locked" } | { "kind": "protocol-mismatch", message: string, } | { "kind": "internal", message: string, } | { "kind": "remote-shell", message: string, } | { "kind": "daemon-busy", message: string, } | { "kind": "port-unavailable", message: string, } | { "kind": "cancelled" } | { "kind": "already-connected" } | { "kind": "node", reason: SshNodeProblem, found: string | null, required: number, command: string, } | { "kind": "npm-missing", command: string, } | { "kind": "deps-install", message: string, } | { "kind": "daemon-stop", message: string, } | { "kind": "daemon-replace", message: string, } | { "kind": "daemon-unproven", message: string, } | { "kind": "daemon-unmanaged", message: string, } | { "kind": "daemon-data-in-use", message: string, } | { "kind": "daemon-running", pid: number, } | { "kind": "failed", message: string, });

/**
 * `{ ok: true }` of a forget: the saved entry is gone. This PC's host-key pins and ssh settings stay as they are.
 */
export type SshForgetDone = { ok: true, };

/**
 * `{ ok: false, message, notice? }` of a forget that could not finish: the server stays saved.
 */
export type SshForgetFailed = { ok: false, message: string, notice?: SshMessage, };

/**
 * `connections/ssh/forget`: the saved entry is removed, or why it could not be (a typed answer, so the reason reaches the window
 * by code).
 */
export type SshForgetResult = SshForgetFailed | SshForgetDone;

/**
 * One server on the way to the target (a ProxyJump hop, then the target itself).
 */
export type SshHopKey = { name: string, role: SshHopRole, status: SshHopStatus, fingerprint?: string, keyType?: string, };

export type SshHopRole = "jump" | "target";

export type SshHopStatus = "trusted" | "unknown" | "changed" | "revoked" | "unreadable" | "pending";

/**
 * A saved SSH server. `open` is true while its server window is open.
 */
export type SshHost = { id: string, name: string,
/**
 * `alias`, `host`, `user@host` or `user@host:port`.
 */
target: string,
/**
 * Epoch ms; always written, `null` before the first connection.
 */
lastConnectedAt: number | null, open: boolean, settings?: SshHostSettings, };

/**
 * What the server's key looks like against this PC's known_hosts. `hops` is set when the connection goes through
 * a jump host: every key on the way.
 */
export type SshHostKeyCheck = { "status": "trusted", authority?: string, hops?: Array<SshHopKey>, } | { "status": "unknown", fingerprint: string, keyType: string, hops?: Array<SshHopKey>, } | { "status": "changed", previous: string, current: string, keyType: string,
/**
 * The name to type to confirm replacing the key.
 */
host: string,
/**
 * The exact command that forgets the old key.
 */
removeCommand: string,
/**
 * The old key is in Mixdog's own known_hosts, so Mixdog may replace it; `false`: only the command above does.
 */
replaceable: boolean, hops?: Array<SshHopKey>, } | { "status": "revoked", fingerprint: string, host: string, } | { "status": "unreachable", message: string, notice?: SshMessage, sshMissing?: SshMissing, };

/**
 * What a saved server remembers besides its name and address.
 */
export type SshHostSettings = {
/**
 * `server`: the server's daemon runs models with the logins stored on the server; absent or `pc`: with this PC's.
 */
modelLogin?: SshModelLogin,
/**
 * Server folder the session opens in: `~`, `~/x` or an absolute server path.
 */
remoteCwd?: string,
/**
 * Private key file on this PC (passed to ssh with `-i`).
 */
identityFile?: string,
/**
 * Re-dial the tunnel when it drops; on unless `false`.
 */
autoReconnect?: boolean,
/**
 * Model providers this server may use through this PC; `null` or absent: every provider enabled on this PC.
 */
allowedProviders?: Array<string> | null,
/**
 * Minutes the server keeps its work after the connection drops (1-10080, default 30).
 */
graceMinutes?: number, };

export type SshInspectParams = { target: string, };

/**
 * The host-key pre-check of one address. `attemptId` is minted by the core and bound to the asking connection: connecting,
 * cancelling and stopping a daemon all name it, and the core connects only to the address and key it inspected.
 */
export type SshInspection = { attemptId: string, check: SshHostKeyCheck, summary?: SshConfigSummary, };

/**
 * Why the server's stored keys cannot be read (its keyring is locked, or its private secrets store is unsafe): the sanitized
 * issue the server's setup reports. Never holds a secret.
 */
export type SshKeychainIssue = { state: string,
/**
 * For an unsafe private store: `permissions`, `owner` or `type`.
 */
kind?: string,
/**
 * The server's fixed, translatable hint.
 */
message: string,
/**
 * The server's secrets folder to repair.
 */
path?: string, };

/**
 * The local half of a cleanup that also forgets the server: whether its saved entry was removed (the remote half is the
 * cleanup's own result). When it failed the server stays saved so Forget can be retried.
 */
export type SshLocalForget = { ok: boolean, error?: string, notice?: SshMessage, };

/**
 * The connection log of one server (ring buffer, secrets removed). `copyText` is the same text with the server's user and
 * host replaced by `<server>`.
 */
export type SshLogView = { lines: Array<string>, copyText: string, };

/**
 * A message the interface words in the user's language: `code` is a stable name (the set is the `message` lists, exported to
 * TypeScript as `sshMessages`) that picks the text, `params` fill the names and numbers in it. The sentence
 * the sender also has in English is only a fallback for logs and for a code a client does not know.
 */
export type SshMessage = { code: string, params: { [key in string]?: string }, };

/**
 * Where ssh was not found, and the command that installs it when there is one.
 */
export type SshMissing = { command: string | null, };

/**
 * Whose provider logins a server's models run on: this PC's (the default) or the server's own.
 */
export type SshModelLogin = "pc" | "server";

/**
 * Why the server's Node is unusable.
 */
export type SshNodeProblem = "missing" | "too-old";

/**
 * `connections/ssh/openEphemeral`: a dev window for `MIXDOG_SSH_TARGET`, not remembered.
 */
export type SshOpenEphemeralParams = { target: string, name: string, };

/**
 * Where an ssh attempt is: reaching the server, checking it, installing, starting its daemon.
 */
export type SshPhase = "connect" | "check" | "install" | "start" | "ready";

export type SshProgress = { attemptId: string, phase: SshPhase, detail?: string, };

/**
 * The tail of the server's `daemon.log`, fetched over ssh.
 */
export type SshServerLog = SshServerLogText | SshServerLogFailed;

/**
 * `{ ok: false, message }` of a server log read.
 */
export type SshServerLogFailed = { ok: false, message: string, };

/**
 * `{ ok: true, text, copyText }` of a server log read.
 */
export type SshServerLogText = { ok: true, text: string, copyText: string, };

/**
 * One provider login stored on a server (its daemon's own config).
 */
export type SshServerLogin = { id: string, name: string, kind: SshServerLoginKind, signedIn: boolean,
/**
 * An API key's effective source on the server, when it reports one.
 */
credentialSource?: SshCredentialSource,
/**
 * The key comes from the server's environment: it cannot be changed or removed here.
 */
fromEnvironment?: boolean,
/**
 * The key is kept in the server's private secrets file (the server has no OS keychain).
 */
storedInPrivateFile?: boolean,
/**
 * A custom provider of the server's own (an `api` row): its key is saved and the provider removed through the
 * custom-provider operations, not the built-in key ones.
 */
custom?: boolean,
/**
 * A custom provider that needs no key at all.
 */
keyless?: boolean,
/**
 * A signed-in subscription's account as the server knows it (its email).
 */
identity?: string, };

export type SshServerLoginCompleteParams = { id: string, flowId: string, redirectUrl: string, };

/**
 * A subscription login running on the server; `forwarded`: the provider's localhost callback port is forwarded from this PC
 * while it is pending.
 */
export type SshServerLoginFlow = { flowId: string, provider: string, state: SshServerLoginFlowState, url: string | null, error: string | null, forwarded: boolean,
/**
 * The device code the provider's page asks for, when the URL does not carry it.
 */
userCode?: string,
/**
 * Whether a pasted address or code can complete the login (absent: unknown, offered).
 */
manualCodeSupported?: boolean,
/**
 * Set by `connections/ssh/serverLoginBegin`: the address the renderer opens with the existing `openExternal` call.
 */
openUrl?: string, };

/**
 * `connections/ssh/serverLoginStatus`, `serverLoginCancel`.
 */
export type SshServerLoginFlowParams = { id: string, flowId: string, };

export type SshServerLoginFlowState = "pending" | "complete" | "failed" | "cancelled" | "expired";

export type SshServerLoginKind = "oauth" | "api";

/**
 * `connections/ssh/serverLoginBegin`, `serverLoginLogout`, `serverLoginRemoveCustom`.
 */
export type SshServerLoginProviderParams = { id: string, provider: string, };

export type SshServerLoginSaveKeyParams = { id: string, provider: string, key: string, };

/**
 * `connections/ssh/serverLoginUpdated`.
 */
export type SshServerLoginUpdatedParams = { id: string, flow: SshServerLoginFlow, };

/**
 * The server's logins as the settings dialog shows them. `connected`: the server's window is attached; `modelLogin`: the
 * mode its daemon runs in now; `providers` only when it runs with the server's own logins.
 */
export type SshServerLogins = { connected: boolean, modelLogin: SshModelLogin | null,
/**
 * Running sessions on the server (`null` when unknown).
 */
busySessions: number | null, providers: Array<SshServerLogin> | null,
/**
 * Set when the server's credential storage needs attention.
 */
keychain?: SshKeychainIssue, };

export type SshUpdateSettingsParams = { id: string, settings: SshHostSettings, };

/**
 * `report`: the server has not taken the first report yet. `file`: it just has, and the published figures are about to follow.
 */
export type StatsAwaits = "report" | "file";

/**
 * Params of `stats/getCreditedPeople`.
 */
export type StatsGetCreditedPeopleParams = { threadId?: ThreadId, };

/**
 * Params of `stats/getSharedStats`.
 */
export type StatsGetSharedStatsParams = { threadId?: ThreadId, input: SharedStatsQuery, };

/**
 * Params of `stats/lookIn`: none; answers `null` at once.
 */
export type StatsLookInParams = Record<string, never>;

/**
 * The next report to the statistics server.
 */
export type StatsNextReport = {
/**
 * The UTC day it is about, `YYYY-MM-DD`.
 */
day: string,
/**
 * Its body, JSON, letter for letter.
 */
body: string,
/**
 * The day is over, and `body` is sent as it is. Otherwise it is what the day comes to so far.
 */
closed: boolean, };

/**
 * Params of `stats/previewStatsReport`.
 */
export type StatsPreviewStatsReportParams = { threadId?: ThreadId, };

/**
 * Result of `stats/previewStatsReport`.
 */
export type StatsReportPreview = {
/**
 * Absent while this data folder does not take part: nothing is counted then.
 */
next?: StatsNextReport, };

/**
 * Params of `stats/setStatsSharing`.
 */
export type StatsSetStatsSharingParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Whether the statistics can be joined, and whether this data folder takes part.
 */
export type StatsSharing = {
/**
 * `false`: this version has no statistics; nothing of them is shown.
 */
offered: boolean, joined: boolean,
/**
 * The person answered whether to take part, or put it off, on any client: the `desktop.statsAsked` of the `config` section,
 * written with `config/value/write` or by an answer (`stats/setStatsSharing`).
 */
asked: boolean,
/**
 * Since when it takes part; absent when it does not.
 */
since?: number,
/**
 * What is still on its way in the first two minutes after joining.
 */
awaits?: StatsAwaits, };

/**
 * Params of `statusline/read`.
 */
export type StatuslineReadParams = {
/**
 * The thread whose footer is read.
 */
sessionId: string,
/**
 * The process id of the front end showing it: routes are kept per host, so two front ends on one machine do not read
 * each other's.
 */
clientHostPid?: number,
/**
 * Tokens the active context holds now, for the context share of the status.
 */
activeContextTokens?: number,
/**
 * The route the front end shows right now, when it knows one the stored routes do not (`options.currentRoute`).
 */
currentRoute?: JsonValue,
/**
 * What the last provider answer reported of usage (`providerOut`), for the limits' quota windows.
 */
providerOut?: JsonValue,
/**
 * The cached quota snapshot the front end holds (`usageSnapshot`: `quotaWindows`, `balance`).
 */
usageSnapshot?: JsonValue, };

/**
 * Result of `statusline/read`. `status` is null when no route resolves; `limits` is null with it.
 */
export type StatuslineReadResult = { status?: JsonValue, limits?: JsonValue, };

/**
 * Params of `storage/cancelStorageClean`.
 */
export type StorageCancelStorageCleanParams = { opId: OpId, threadId?: ThreadId, runId: string, };

/**
 * Result of `storage/cancelStorageClean`.
 */
export type StorageCleanCancelled = {
/**
 * `false` when no such run is at work.
 */
cancelled: boolean, };

export type StorageCleanFailure = { id: string,
/**
 * Absent when the id names nothing listed.
 */
kind?: StorageKind, name: string, reason: StorageRefusal,
/**
 * The owner's own words, for `refused` and `locked`.
 */
message?: string, };

/**
 * What `storage/cleanStorage` deletes.
 */
export type StorageCleanInput = {
/**
 * Ids `listStorageItems` gave, 1 to 5000.
 */
ids: Array<string>,
/**
 * Where the choice was made: the list of a kind, or without it the one of all that is safe. It is told on with the run and
 * decides nothing.
 */
kind?: StorageKind,
/**
 * Those of `ids` the person agreed to lose although they hold uncommitted or unmerged work: of the preview's `losses`. Every
 * other one that does stays. The preview itself does not read it.
 */
confirmed?: Array<StorageLoss>, };

/**
 * Result of `storage/previewStorageClean`: what a choice comes to, for the question before it is deleted.
 */
export type StorageCleanPreview = {
/**
 * Those of the ids that are still what was listed and can go as far as the last measurement knows.
 */
count: number,
/**
 * What their deletion frees.
 */
bytes: number,
/**
 * In how many different conversations any picture, video or attachment among them is shown; absent while that is not known.
 */
conversations?: number,
/**
 * The worktrees among the ids that hold work, with what of it is lost, looked at now: what the question names, and what
 * `confirmed` of `storage/cleanStorage` takes back. One that is not here any more changed since it was listed.
 */
losses?: Array<StorageLoss>, };

/**
 * One deletion of chosen items, as far as it is.
 */
export type StorageCleanRun = { runId: string,
/**
 * `input.kind` of the call that started it: the row it belongs to, on every device.
 */
kind?: StorageKind,
/**
 * Grows with every change of the run.
 */
seq: number, state: StorageCleanState, total: number,
/**
 * Items that had their turn, the failed ones included.
 */
done: number, freedBytes: number,
/**
 * The name of the item at work.
 */
current?: string,
/**
 * Items that stayed.
 */
failed: number,
/**
 * The first 200 of them.
 */
failures: Array<StorageCleanFailure>, startedAt: number, finishedAt?: number, };

/**
 * Result of `storage/cleanStorage`, before the first deletion; how it goes is told by `storage/clean/updated`.
 */
export type StorageCleanStarted = {
/**
 * `false`: another run is at work (`run`), and nothing of this call was taken up.
 */
started: boolean, run: StorageCleanRun,
/**
 * What more could be chosen where this run was started: with `input.kind` the other items of the kind that can go, without
 * it the other safe ones.
 */
left: number, };

export type StorageCleanState = "running" | "stopping" | "completed" | "cancelled" | "interrupted" | "failed";

/**
 * Params of `storage/cleanStorage`.
 */
export type StorageCleanStorageParams = { opId: OpId, threadId?: ThreadId, input: StorageCleanInput, };

/**
 * Params of `storage/clean/updated`: progress, and the end.
 */
export type StorageCleanUpdatedParams = { run: StorageCleanRun, };

/**
 * Params of `storage/getStorageSummary`.
 */
export type StorageGetStorageSummaryParams = { threadId?: ThreadId, };

export type StorageItem = {
/**
 * Opaque. It names the item as it was listed: once the item changed, the same thing is listed under another id and this
 * one is refused as `changed`.
 */
id: string,
/**
 * Opaque. It names the thing itself: the same for as long as it is there, whatever it is like. Nothing is chosen by it.
 */
subject: string, kind: StorageKind,
/**
 * A title, branch or file name; empty when it has none.
 */
name: string, detail: StorageItemDetail,
/**
 * What its deletion frees: nothing something else still holds is counted.
 */
bytes: number,
/**
 * `bytes` is not whole yet.
 */
measuring: boolean,
/**
 * The app itself considers it disposable. Never a conversation, picture, video or attachment.
 */
safe: boolean,
/**
 * Why it cannot go now; absent when it can.
 */
inUse?: StorageRefusal, };

/**
 * The quiet facts under an item's name; each one absent when it does not apply or is not known.
 */
export type StorageItemDetail = { owner?: StorageOwner,
/**
 * The title of the conversation it belongs to, where that is not the item's own name.
 */
ownerTitle?: string,
/**
 * The folder a worktree or conversation belongs to.
 */
projectPath?: string,
/**
 * Worktree: its commits are all in the branch it came from.
 */
merged?: boolean,
/**
 * Worktree: how many of its commits that branch lacks.
 */
unmerged?: number,
/**
 * Worktree: how many files have uncommitted changes, or are ignored by git and made by no install.
 */
uncommitted?: number,
/**
 * Picture, video, attachment: in how many conversations it is shown.
 */
conversations?: number, lastUsedAt?: number,
/**
 * Temporary: files the conversation set aside to keep, which the app itself removes only with the conversation. Otherwise
 * it is what the conversation's commands left behind.
 */
setAside?: boolean, };

/**
 * Result of `storage/listStorageItems`, largest first.
 */
export type StorageItems = { items: Array<StorageItem>, nextCursor?: string,
/**
 * All the query matches, not this page.
 */
total: number, totalBytes: number, measuring: boolean, };

/**
 * Which items `storage/listStorageItems` lists: those of `kind`, or with `safe` those of every kind the app itself considers
 * disposable. One of the two is given.
 */
export type StorageItemsQuery = { kind?: StorageKind, safe?: boolean,
/**
 * `nextCursor` of the page before.
 */
cursor?: string,
/**
 * Default 100, at most 500.
 */
limit?: number, };

/**
 * What a part of the data folder is.
 */
export type StorageKind = "worktrees" | "temporary" | "conversations" | "agentWork" | "media" | "attachments" | "other";

export type StorageKindUsage = { kind: StorageKind,
/**
 * What is known so far.
 */
bytes: number,
/**
 * `bytes` is not whole yet.
 */
measuring: boolean,
/**
 * Something of the kind can be chosen for deletion.
 */
cleanable: boolean, };

/**
 * Params of `storage/listStorageItems`.
 */
export type StorageListStorageItemsParams = { threadId?: ThreadId, query: StorageItemsQuery, };

/**
 * A worktree with work in it and what is lost with it, as `storage/previewStorageClean` tells it for the question; sent back as it
 * is in `confirmed` once the person agreed. One that holds other work by the time it is its turn stays.
 */
export type StorageLoss = { id: string,
/**
 * Files with uncommitted changes and those nothing else has; absent: none.
 */
uncommitted?: number,
/**
 * Commits the branch it came from lacks; absent: none.
 */
unmerged?: number,
/**
 * The first of those `uncommitted` counts that are no `copies`, by their paths below the worktree: at most five, sorted.
 */
files?: Array<string>,
/**
 * The first of those `uncommitted` counts that are included files (`.env` and the like) edited here, or the last of their
 * kind as the project changed or lost its own: at most five, sorted.
 */
copies?: Array<string>,
/**
 * Opaque: stands for this very work, by its content. Without it nothing with work in it is deleted.
 */
stamp?: string, };

/**
 * Whose an item is.
 */
export type StorageOwner = "conversation" | "agent" | "bot" | "orphan" | "unwritten";

/**
 * Params of `storage/previewStorageClean`.
 */
export type StoragePreviewStorageCleanParams = { threadId?: ThreadId, input: StorageCleanInput, };

/**
 * Why an item is not deleted, now (`StorageItem.inUse`) or when its turn came (`StorageCleanFailure.reason`).
 */
export type StorageRefusal = "running" | "recent" | "needed" | "unread" | "uncommitted" | "unmerged" | "changed" | "locked" | "unknown" | "refused" | "kept";

export type StorageState = "ok" | "durabilityPending" | "indeterminate";

/**
 * Result of `storage/getStorageSummary`: the last measurement, at once; a stale one is measured again behind it and told by
 * `storage/summary/updated`.
 */
export type StorageSummary = { totalBytes: number,
/**
 * Every kind, always in the same order.
 */
kinds: Array<StorageKindUsage>,
/**
 * What the items of `listStorageItems({ safe: true })` free.
 */
safeBytes: number, safeCount: number,
/**
 * Some size is not known yet: the totals are lower bounds.
 */
measuring: boolean,
/**
 * When the last whole measurement ended; absent before the first.
 */
measuredAt?: number,
/**
 * The deletion that runs, or the last one.
 */
clean?: StorageCleanRun, };

/**
 * Params of `storage/summary/updated`: a measurement got further or ended, or something was deleted.
 */
export type StorageSummaryUpdatedParams = { summary: StorageSummary, };

/**
 * Caller options of `turn/start` (today's `DesktopSubmitOptions` without the
 * host-only fields `device`, `hop`, `roomRow`, `origin`; a request carrying
 * any of them is `invalidParams`, P §4.3).
 */
export type SubmitOptions = {
/**
 * Today's submit `id`: the client's correlation id reused by queue and transcript.
 */
clientSubmissionId?: string, submittedAt?: number, displayText?: string, goalCommand?: string, retryFailedTurn?: boolean,
/**
 * The failed user message a retry replays from the model history (`retryTurnId`).
 */
retryTurnId?: string,
/**
 * The failed attempt of that message (`retryAttemptId`).
 */
retryAttemptId?: string, priority?: PromptPriority, pastedImages?: { [key in string]?: PromptAttachment }, pastedTexts?: { [key in string]?: PastedText }, kickoff?: boolean,
/**
 * The agent tool's `context` of a queued follow-up (`submitAsync` option `context`): kept on
 * the queue entry as Node keeps it. Host-only: a connection's request carrying it is
 * `invalidParams`.
 */
context?: string,
/**
 * The stored files' sizes by `attachmentRef`, which the message's attachment records take
 * in place of a part's claimed `sizeBytes` (`attachmentBlobSize`). Host-only, like `context`.
 */
attachmentSizes?: { [key in string]?: number },
/**
 * A follow-up that only joins a running turn's queue; an idle session refuses it instead of starting a turn. Host-only.
 */
queueOnly?: boolean, };

/**
 * The core's attach decision, the same object for every subscribing method.
 * Wire order after the response: replay frames or a snapshot at
 * `startSeq - 1`, then live events from `startSeq`.
 */
export type Subscription = { id: SubscriptionId, mode: SubscriptionMode, epoch: FeedEpoch, startSeq: number,
/**
 * The first seq published after this attach. A replay's frames are below it: they were published while the client was away
 * (Node's relay sent a phone only what happened while it was connected). Absent from a core that predates it.
 */
liveSeq: number,
/**
 * Positioned deliveries still to fold at `liveSeq - 1` after reaching that seq. Zero on a positioned snapshot.
 */
replayTail?: number, };

/**
 * One subscription of one connection to one feed.
 */
export type SubscriptionId = string;

export type SubscriptionMode = "replay" | "snapshot";

/**
 * Params of `system/ports/subscribe`.
 */
export type SystemPortsSubscribeParams = Record<string, never>;

/**
 * Params of `system/ports/unsubscribe`.
 */
export type SystemPortsUnsubscribeParams = Record<string, never>;

/**
 * What became of the message a takeover named.
 */
export type TakeoverMessage = "successor" | "queued" | "consumed";

/**
 * Params of `takeover/ready`: takeover `takeover_id` of session `session_id`.
 */
export type TakeoverReadyParams = { sessionId: string, takeoverId: string, };

/**
 * Result of `takeover/ready`: true once the person may act on the takeover, false when it ended first or was never seen.
 */
export type TakeoverReadyResult = { ready: boolean, };

/**
 * Why a takeover was refused. The checks run in this order, before anything is changed, and the first that applies is named.
 */
export type TakeoverRefusal = "noRunningTurn" | "turnNotTakeable" | "stopClaimed" | "takenOver" | "tooLate" | "turnMismatch" | "messageUndeliverable";

/**
 * Params of `takeover/state`: the secret request ids the client asks about (none: no slot is read).
 */
export type TakeoverStateParams = { secretRequestIds: Array<string>, };

/**
 * Result of `takeover/state`.
 */
export type TakeoverStateResult = {
/**
 * Every session with an open takeover, by session id.
 */
held: Array<HeldTakeover>,
/**
 * The step of a screen takeover some session holds: Computer Use refuses new operations for every session meanwhile.
 */
screen?: string,
/**
 * The ids among `secretRequestIds` whose one-shot value slot holds a value.
 */
secretSlots: Array<string>, };

/**
 * The surface a held takeover names.
 */
export type TakeoverSurface = "browser" | "computer";

/**
 * Params of `terminal/attach`.
 */
export type TerminalAttachParams = { tabId: TerminalTabId, resumeFrom?: JsonValue, };

/**
 * Params of `terminal/dispose`.
 */
export type TerminalDisposeParams = { opId: OpId, tabId: TerminalTabId, };

/**
 * Params of `terminal/ensure`.
 */
export type TerminalEnsureParams = { opId: OpId, tabId?: TerminalTabId, options: JsonValue, };

/**
 * Params of `terminal/focus`.
 */
export type TerminalFocusParams = { tabId: TerminalTabId, focused: boolean, };

export type TerminalInputParams = { tabId: TerminalTabId, data: string, };

/**
 * Params of `terminal/pause`.
 */
export type TerminalPauseParams = { tabId: TerminalTabId, };

/**
 * Params of `terminal/profiles`.
 */
export type TerminalProfilesParams = Record<string, never>;

export type TerminalResizeParams = { tabId: TerminalTabId, cols: number, rows: number,
/**
 * A phone showing the terminal claims the PTY size (Node's `termResize` `phoneOwner`): the
 * claim holds for 30 s unless renewed, the newest claim owns, and zero columns or rows with
 * `claim` release it. Without `claim` the resize is ignored while any claim stands.
 */
claim?: boolean, };

/**
 * Params of `terminal/resume`.
 */
export type TerminalResumeParams = { tabId: TerminalTabId, };

/**
 * Terminal tab id.
 */
export type TerminalTabId = string;

/**
 * Active-state flags of a loaded thread (Codex flags plus Mixdog's).
 */
export type ThreadActiveFlag = "waitingOnApproval" | "waitingOnUserInput" | "quotaWaiting" | "goalActive" | "backgroundJobs";

/**
 * Params of `thread/agentControl`.
 */
export type ThreadAgentControlParams = { opId: OpId, threadId?: ThreadId, args?: JsonValue, };

export type ThreadAgents = { agentWorkers: Array<JsonValue>, agentJobs: Array<JsonValue>, agentScope: JsonValue | null, };

/**
 * `thread/approval/answerNotification`: the approval the notification was about, in the thread it waits in.
 */
export type ThreadApprovalAnswerNotificationParams = { threadId: ThreadId, approvalId: string, action: ApprovalNotificationAction, };

export type ThreadApprovalAnswerNotificationResponse = { outcome: ApprovalNotificationOutcome, };

/**
 * `thread/approval/answer`: a card's decision on the approval request `approval_id` (the server request's id) of the thread it
 * waits in, the `result` a server-request response would carry.
 */
export type ThreadApprovalAnswerParams = { threadId: ThreadId, approvalId: string, result: JsonValue, };

/**
 * `accepted`: this decision resolved the request; `false` when it was resolved or resolving already (Node's
 * `resolveToolApprovalForSession` result).
 */
export type ThreadApprovalAnswerResponse = { accepted: boolean, };

export type ThreadApprovals = { toolApprovalResult?: ToolApprovalResult, handoffQuestions?: Array<JsonValue>, };

/**
 * Params of `thread/askSide`.
 */
export type ThreadAskSideParams = { opId: OpId, threadId?: ThreadId, question: string,
/**
 * A question the client asks on its own, not one the user typed (a guess at the user's next message): it goes out
 * as written, never compacts the session to make room, and a reply that is no answer is the empty text.
 */
background?: boolean, };

export type ThreadBackgroundTerminalOutputParams = { threadId: ThreadId, taskId: string,
/**
 * Byte offset in the monotonic viewer output stream (`0` or absent for a full folded snapshot,
 * otherwise the previous reply's `nextOffset`).
 */
offset?: number, waitMs?: number, };

/**
 * One slice of a background shell job's visible combined output (`thread/backgroundTerminals/output`).
 * `offset` and `nextOffset` share one monotonic coordinate space: UTF-8 byte positions in the job's
 * visible output stream (from `0` at stream start to `nextOffset` at the end of `text`).
 * Incremental replies (`truncated: false` with `offset > 0`) return the delta `[offset, nextOffset)`.
 * Snapshot replies (`offset == 0` requested, or `truncated: true` when the reader fell behind, crossed
 * a post-finish line rewrite, or resumed against a post-restart recovered log) return the folded view
 * spanning `[offset, nextOffset)` so the caller replaces its buffer and continues from `nextOffset`.
 */
export type ThreadBackgroundTerminalOutputResponse = { found: boolean, running: boolean, status: string, exitCode?: number, text: string,
/**
 * Start byte position of `text` in the monotonic viewer output stream (same coordinate space as `nextOffset`).
 */
offset: number,
/**
 * End byte position of `text` in the monotonic viewer output stream; pass as the next request's `offset`.
 */
nextOffset: number,
/**
 * `true` when earlier head output was omitted or the caller's requested `offset` no longer applies
 * (reset the viewer buffer and replace it with `text`).
 */
truncated: boolean, };

export type ThreadBackgroundTerminalParams = { threadId: ThreadId, opId: OpId, taskId: string, };

/**
 * Params of `thread/cancelSide`.
 */
export type ThreadCancelSideParams = { opId: OpId, threadId?: ThreadId, targetThreadId?: ThreadId, };

export type ThreadClearParams = { threadId: ThreadId, opId: OpId, rebuildPrompt?: boolean, };

/**
 * Params of `thread/clearSessionChangeHistory`.
 */
export type ThreadClearSessionChangeHistoryParams = { opId: OpId, threadId?: ThreadId, };

export type ThreadCompactStartParams = { threadId: ThreadId, opId: OpId, options?: JsonValue, };

export type ThreadContext = { contextPercent?: number, contextTokens?: number, contextDefaultPercent?: number, contextWindow: number, displayContextWindow: number, autoCompactTokenLimit: number, stats?: JsonValue, rawContextWindow?: number, effectiveContextWindowPercent?: number, compactBoundaryTokens?: number, };

/**
 * Params of `thread/contextStatus`.
 */
export type ThreadContextStatusParams = { threadId?: ThreadId, options?: JsonValue, };

export type ThreadContinueInModelParams = { threadId: ThreadId, opId: OpId, route: ModelSelection, };

/**
 * What a client says of a thread whose stored log takes no write (`ThreadState.damage`).
 */
export type ThreadDamage = {
/**
 * `thread/repair` can make the thread take writes again. `false`: contents the thread's state needs are missing, which a
 * cut brings none of back; the thread can still be read, forked and deleted.
 */
repairable: boolean,
/**
 * When the newest message that stays was written (epoch ms); `null` when none tells its time.
 */
keptUntil: number | null, };

export type ThreadDeleteParams = { threadId: ThreadId, opId: OpId,
/**
 * Today's `deleteSessionIfIdle` expectation (e.g. `{lastUsedAt}`); not idle → the reply `{deleted: false, reason}`, never an error.
 */
ifIdle?: JsonValue, };

export type ThreadFinalAnswerReadParams = { threadId: ThreadId, startedAt: number, };

export type ThreadForkParams = {
/**
 * The source thread; it is never changed.
 */
threadId: ThreadId, opId: OpId,
/**
 * Inherit into this existing empty thread (today's `inheritFrom`); absent creates a new thread.
 */
intoThreadId?: ThreadId, route?: ModelSelection, compact?: boolean,
/**
 * A prompt's history position: the copy ends before that prompt.
 */
beforePosition?: string,
/**
 * A reply's history position: the copy ends where that reply's turn ends.
 */
throughPosition?: string, };

/**
 * One publication of the session's state as Node's frame publisher made it (`frame-batched-store.mjs`): the changes
 * since the previous `thread/frame` are one state, and `structureRevision` goes up by one when they changed the rows'
 * structure. Only a reader that shows Node's frames (the phone) reads it; the other notifications are unchanged.
 */
export type ThreadFrameParams = { threadId: ThreadId, structureChanged: boolean, };

/**
 * Params of `thread/getBranchMenu`.
 */
export type ThreadGetBranchMenuParams = { threadId?: ThreadId, };

/**
 * Params of `thread/getSessionUsage`.
 */
export type ThreadGetSessionUsageParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `thread/getSessionWorktreeWork`.
 */
export type ThreadGetSessionWorktreeWorkParams = { threadId?: ThreadId, input?: JsonValue, };

export type ThreadGoalControlParams = { threadId: ThreadId, opId: OpId,
/**
 * Today's `goalControl` action other than set/clear.
 */
action: string, args?: JsonValue, };

export type ThreadGoalSetParams = { threadId: ThreadId, opId: OpId, goal: JsonValue, };

export type ThreadHistoryResetParams = { threadId: ThreadId, reason: HistoryResetReason,
/**
 * Items after this one are discarded; absent for `clear`.
 */
fromItemId?: ItemId,
/**
 * `hasOlder` of the thread's transcript after the reset: the only change of
 * that flag outside a snapshot.
 */
hasOlder: boolean, };

/**
 * A thread (today's session, including agent homes, group-room logs and sub-agent sessions).
 */
export type ThreadId = string;

export type ThreadIdParams = { threadId: ThreadId, };

/**
 * Params of `thread/imageRecovery`.
 */
export type ThreadImageRecoveryParams = { opId: OpId, threadId?: ThreadId, action: ImageRecoveryAction, };

/**
 * Params of `thread/inheritancePreflight`.
 */
export type ThreadInheritancePreflightParams = { threadId?: ThreadId, sourceThreadId?: ThreadId, selection?: JsonValue, };

export type ThreadItem = { "type": "userMessage", id: ItemId, content: Array<UserInput>,
/**
 * Device that submitted the prompt (host-stamped).
 */
device?: string,
/**
 * The client correlation id of the submit.
 */
clientSubmissionId?: string,
/**
 * The turn's change-record key (what review reads and reverts address).
 */
checkpointId?: string, appliedSkills?: Array<string>,
/**
 * The row text Node shows, chips included; the client's `user` row `text`.
 * Computed at commit (migration: for 1.4.5 history).
 */
displayText: string,
/**
 * Whether the prompt belongs in the composer's prompt history.
 * Computed at commit (migration: for 1.4.5 history).
 */
countsForPromptHistory: boolean,
/**
 * Sender, attachments, reactions and the other facts of the row.
 */
details?: UserRowDetails, meta: ItemMeta, } | { "type": "agentMessage", id: ItemId, text: MaybeBlob<string>,
/**
 * Tool use an imported assistant message recorded (Node `importedToolRuns`); the
 * client draws each as tool cards. Empty for every other message.
 */
importedToolRuns?: Array<ImportedToolRun>, meta: ItemMeta, } | { "type": "reasoning", id: ItemId, summary: Array<string>, content: Array<string>, meta: ItemMeta, } | { "type": "contextCompaction", id: ItemId, summary?: MaybeBlob<string>,
/**
 * How it ended; the divider's label (`Conversation compacted`, `Compact failed`, …) and
 * stats are `meta.label` and `meta.detail`.
 */
status?: CompactionStatus, meta: ItemMeta, } | { "type": "subAgentActivity", id: ItemId, agent: string, threadId?: ThreadId, meta: ItemMeta, } | { "type": "toolCall", id: ItemId, name: string, input: JsonValue, output?: MaybeBlob<JsonValue>,
/**
 * The tool row's shared facts (call id, display args/result, timing, aggregate).
 */
run?: ToolRun, meta: ItemMeta, } | { "type": "turnEnd", id: ItemId, status: TurnEndStatus, elapsedMs: number, verb?: string, checkpointId?: string,
/**
 * The turn's last assistant row, on a `done` end.
 */
finalAssistantId?: ItemId,
/**
 * A `failed` end's reason, details, error kind and quota stop.
 */
detail?: string, errorDetails?: string, errorKind?: { [key in string]?: JsonValue }, quota?: { [key in string]?: JsonValue }, skippedFallbacks?: Array<SkippedFallback>, changes?: TurnEndChanges, meta: ItemMeta, } | { "type": "statusRow", id: ItemId, kind: string, meta: ItemMeta, } | { "type": "roomRow", id: ItemId, room: RoomLine, text: MaybeBlob<string>, attachments?: Array<MessageAttachment>, images?: Array<ImageChip>, reactions?: Array<MessageReaction>, meta: ItemMeta, } | { "type": "agentJob", id: ItemId, tag?: string, taskId?: string, meta: ItemMeta, };

export type ThreadItemsListParams = { threadId: ThreadId, turnId?: TurnId, cursor?: ItemsCursor, limit?: number, sortDirection?: SortDirection, byteBudget?: number, };

export type ThreadItemsListResponse = { data: Array<ThreadItem>, hasOlder: boolean, hasNewer: boolean, nextCursor?: string, backwardsCursor?: string, };

export type ThreadItemsReadParams = { threadId: ThreadId, itemIds: Array<ItemId>, turnId?: TurnId, };

export type ThreadItemsReadResponse = { items: Array<ThreadItem>, };

export type ThreadListParams = { cursor?: string, limit?: number, sortKey?: string, sortDirection?: SortDirection, archived?: boolean, cwd?: string, searchTerm?: string, };

export type ThreadListResponse = { data: Array<ThreadSummary>, nextCursor?: string, backwardsCursor?: string, };

/**
 * Params of `thread/listShellJobs`.
 */
export type ThreadListShellJobsParams = { threadId?: ThreadId, };

/**
 * Params of `thread/listStoppableShellJobs`.
 */
export type ThreadListStoppableShellJobsParams = { threadId?: ThreadId, };

/**
 * Params of `thread/mergeWorkspace`.
 */
export type ThreadMergeWorkspaceParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

export type ThreadMetadataUpdateParams = { threadId: ThreadId, opId: OpId, favorite?: boolean,
/**
 * Today's `setSessionProject`.
 */
projectPath?: string, };

export type ThreadModelMessagesListParams = { threadId: ThreadId, start: number, limit?: number, };

export type ThreadNameSetParams = { threadId: ThreadId, opId: OpId, title: string, };

export type ThreadNameUpdatedParams = { threadId: ThreadId, title: string, };

/**
 * `thread/notification`: a runtime notification (a finished background task, a channel
 * message) as Node's `runtime.onNotification` delivers it. The delivered text also lands as
 * a `task-notification` user row; this is the live event with its status.
 */
export type ThreadNotificationParams = { threadId: ThreadId, turnId?: TurnId, content: string,
/**
 * Node's `meta`; `meta.status` is `completed`, `failed`, `cancelled`, `canceled` or
 * `timed_out` when the notification settles a task.
 */
meta: JsonValue, };

export type ThreadOpParams = { threadId: ThreadId, opId: OpId, };

export type ThreadPageParams = { threadId: ThreadId, cursor?: string, limit?: number, };

/**
 * Params of `thread/pushNotice`.
 */
export type ThreadPushNoticeParams = { opId: OpId, threadId?: ThreadId, text: string, level?: string, code?: string, params?: { [key in string]?: string }, detail?: string, };

export type ThreadQueueChangedParams = { threadId: ThreadId, queued: Array<JsonValue>, };

export type ThreadQueueDeleteParams = { threadId: ThreadId, opId: OpId,
/**
 * Absent with `restore`: every queued entry is handed back (today's `restoreQueued` with no id).
 */
queuedId?: QueuedId,
/**
 * Today's `restoreQueued` submission identity.
 */
submissionId?: string,
/**
 * Hand the entry back to the composer.
 */
restore: boolean,
/**
 * The composer's text when the entry is handed back (today's `restoreQueued` first
 * argument): the reply's `text` ends with it.
 */
currentText?: string, };

export type ThreadReadParams = { threadId: ThreadId, window?: ResumeWindow, includeTurns?: boolean, };

export type ThreadReadResponse = { thread: ThreadSummary, state: ThreadState, items: Array<ThreadItem>, hasOlder: boolean, turns?: Array<Turn>, };

export type ThreadReadStateUpdateParams = { threadId: ThreadId, opId: OpId, messageCount: number, consumedUnread?: boolean, };

/**
 * Params of `thread/reapplyTurnChanges`.
 */
export type ThreadReapplyTurnChangesParams = { opId: OpId, threadId?: ThreadId, checkpointId: string, file: JsonValue, revision: number, };

/**
 * Params of `thread/rememberPromptHistory`.
 */
export type ThreadRememberPromptHistoryParams = { threadId: ThreadId, opId: OpId, text: string, };

/**
 * Params of `thread/repair`.
 */
export type ThreadRepairParams = { threadId: ThreadId, };

export type ThreadRepairResponse = {
/**
 * Always `true`: the thread takes writes, repaired now or found with nothing to repair. Any other end is an error.
 */
repaired: boolean,
/**
 * When the newest message the thread holds before the cut was written (epoch ms); `null` when none tells its time.
 */
keptUntil: number | null, };

/**
 * Params of `thread/requestWorktree`.
 */
export type ThreadRequestWorktreeParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `thread/resizeImage`.
 */
export type ThreadResizeImageParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * Params of `thread/restoreOlderTranscript` and `thread/restoreNewerTranscript`.
 */
export type ThreadRestoreTranscriptParams = { threadId?: ThreadId, };

export type ThreadResumeParams = { threadId: ThreadId, window: ResumeWindow, resumeFrom?: ThreadResumePosition,
/**
 * `true`: the positioned projection. The subscription holds ranges of the transcript, first the newest rows
 * `window` asks for with what the running turn depends on, changed with `thread/window/set`; transcript events
 * reach it as `thread/transcript/changed`. Absent or `false`: the feed as it was.
 */
positionedWindow?: boolean, };

/**
 * Thread resume position: replay requires an equal window (P §6.3 rule 3).
 */
export type ThreadResumePosition = { epoch: FeedEpoch, seq: number, window: ResumeWindow, subscriptionId?: SubscriptionId, windowVersion?: number, };

export type ThreadResumeResponse = { thread: ThreadSummary, subscription: Subscription, };

/**
 * Params of `thread/revertTurnChanges`.
 */
export type ThreadRevertTurnChangesParams = { opId: OpId, threadId?: ThreadId, checkpointId: string, file: JsonValue, revision: number, };

/**
 * Params of `thread/revertTurnReviewFile`.
 */
export type ThreadRevertTurnReviewFileParams = { opId: OpId, threadId?: ThreadId, file: string, checkpointId?: string, };

/**
 * Params of `thread/revertTurnReview`.
 */
export type ThreadRevertTurnReviewParams = { opId: OpId, threadId?: ThreadId, checkpointId?: string, };

export type ThreadRewindParams = { threadId: ThreadId, opId: OpId, itemId: ItemId, restoreFiles?: boolean, };

/**
 * `thread/rewindTargets/list`.
 */
export type ThreadRewindTargetsListParams = { threadId: ThreadId, cursor?: string, limit?: number, };

export type ThreadRewindTargetsListResponse = {
/**
 * Newest first.
 */
data: Array<RewindTarget>, nextCursor?: string, };

/**
 * A group room's log as its views see it while the room runs (Node `agent-room-views.ts`
 * `decorateRoomSnapshot`, pushed with the room's session state): the client lays it over the
 * room log thread's own fields. Absent when the room has no exchange state and no handed-off
 * questions.
 */
export type ThreadRoomView = {
/**
 * The room has an exchange state: the log reads busy (so the composer offers stop).
 */
busy: boolean,
/**
 * The speaking member's pending approval, as Node's queue presents it (`toolApproval`).
 */
toolApproval?: JsonValue,
/**
 * The typing row naming who speaks (`{ kind: 'notice', id, tone: 'info', text, room: { kind:
 * 'typing', speaker, name } }`), shown after the transcript.
 */
typing?: JsonValue,
/**
 * The supervisor is choosing the next speaker (between two members' turns, or before the first): `typing` is then the
 * hand-off row, which names nobody, so the band keeps its place until the next speaker replaces it or the room finishes.
 */
deciding?: boolean,
/**
 * The questions of sessions the members handed work to, while they wait.
 */
handoffQuestions?: Array<JsonValue>, };

export type ThreadRoute = {
/**
 * Always sent, `null` before the conversation has a provider (context-state.mjs `routeState`: `runtime.sessionProvider ?? null`).
 */
sessionProvider?: string, sessionModel?: string, fast?: boolean, fastCapable?: boolean, autoEffort?: boolean, effortAuto?: boolean, modelParameters?: { [key in string]?: string }, selectedContextWindow?: number, effort?: string, provider?: string, model?: string, accountPin?: string, turnEffort?: string, effortOptions?: Array<JsonValue>, cwd?: string, sessionForkedFrom?: string, systemShell?: JsonValue, webSearchRoute?: JsonValue, autoClear?: JsonValue, };

export type ThreadRuntime = { busy: boolean,
/**
 * The turn that is running; absent while none is. A turn's end is written once, when the turn closes: an end of
 * another turn than this one closed a turn that is over, whatever `busy` says.
 */
turnId?: TurnId, commandBusy: boolean, thinking?: JsonValue, spinner?: JsonValue, commandStatus?: JsonValue, progressHint?: JsonValue, activeTools?: JsonValue, storage?: StorageState,
/**
 * Provider keepalives seen while no content arrives (SPEC §4.9), epoch ms.
 */
waitingOnProviderSince?: number, clientHostPid?: number, toasts: Array<JsonValue>, activeToolSummary?: string, toolMode?: string, setupChanged?: JsonValue,
/**
 * The session's open turn loop, absent while none is open: `{ startedAt, turnId, running, queued, shells, reports }`, its
 * start (epoch ms) and first turn, and what holds it by kind (agents at work, agents waiting to start or for execution
 * capacity, shell jobs, reports on their way or queued continuations), for a label only.
 */
turnLoop?: JsonValue, };

export type ThreadSearchParams = { query: string, };

/**
 * Params of the `thread/<section>/updated` notifications: one typed section of the projection.
 */
export type ThreadSectionParams<T> = { threadId: ThreadId, value: T, };

/**
 * Params of `thread/selectBranch`.
 */
export type ThreadSelectBranchParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * The session options Node's `createMixdogSessionRuntime` takes (headless exec sets all of
 * them, `headless-exec.mjs` `createHeadlessSessionRuntime`). Stored in the thread's header.
 */
export type ThreadSessionOptions = {
/**
 * Node default `interactive`.
 */
toolProfile?: ToolProfile,
/**
 * Node default `full`.
 */
toolMode?: SessionToolMode,
/**
 * Node default none: approvals go to a person. Under `implicit` every approval ask is
 * denied at once with Node's text, as when no approval UI is wired.
 */
approvalMode?: ApprovalMode,
/**
 * Node default `false`: the session may not delegate to agents.
 */
disallowDelegation?: boolean,
/**
 * Node default `true`: finished background work wakes the session.
 */
autoWakeCompletions?: boolean,
/**
 * The web-search feature switch for this session (`MIXDOG_FEATURE_WEB_SEARCH`).
 */
webSearch?: boolean,
/**
 * The memory feature switch for this session (`MIXDOG_FEATURE_MEMORY`).
 */
memory?: boolean, };

/**
 * Params of `thread/setCwd`.
 */
export type ThreadSetCwdParams = { opId: OpId, threadId?: ThreadId, path: string, };

/**
 * Params of `thread/setEffort`.
 */
export type ThreadSetEffortParams = { opId: OpId, threadId?: ThreadId, value: string, options?: JsonValue, };

/**
 * Params of `thread/setOrchestrationMode`.
 */
export type ThreadSetOrchestrationModeParams = { opId: OpId, threadId?: ThreadId, mode: string, options?: JsonValue, };

/**
 * Params of `thread/setOutputStyle`.
 */
export type ThreadSetOutputStyleParams = { opId: OpId, threadId?: ThreadId, value: string, };

/**
 * Params of `thread/setProgressHint`.
 */
export type ThreadSetProgressHintParams = { threadId?: ThreadId,
/**
 * Absent or empty: the hint is cleared.
 */
text?: string,
/**
 * `info` when not sent.
 */
tone?: string,
/**
 * A finite number is rounded and held in 0..=100.
 */
percent?: number, };

/**
 * Params of `thread/setToolMode`.
 */
export type ThreadSetToolModeParams = { opId: OpId, threadId?: ThreadId, mode: string, };

/**
 * Params of `thread/setWorkflow`.
 */
export type ThreadSetWorkflowParams = { opId: OpId, threadId?: ThreadId, workflowId: string, options?: JsonValue, };

export type ThreadSnapshotParams = { thread: ThreadSummary, state: ThreadState, items: Array<ThreadItem>, hasOlder: boolean,
/**
 * On the snapshot of a positioned subscription: the ranges it holds from this snapshot on. `items` are then the
 * rows no record holds (the running turn's in-progress items and live-only rows), every one of them whatever the
 * window asked for, and the stored records are in `window.added`. A record shown and not yet stored is in
 * neither: it arrives as its unit once it is stored.
 */
window?: SnapshotWindow, };

/**
 * Params of `thread/stageAttachmentOriginal`.
 */
export type ThreadStageAttachmentOriginalParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * `thread/stage/updated`: a run stage a client shows as its status, not a transcript row (Node's `onStageChange`
 * relayed to the turn's `applyStageChange`: the spinner's mode and verb), with the stage's detail.
 */
export type ThreadStageUpdatedParams = { threadId: ThreadId, stage: string, detail?: JsonValue, };

export type ThreadStartKind = "project" | "projectTask" | "task" | "control";

export type ThreadStartParams = { opId: OpId, kind: ThreadStartKind, projectPath?: string, draft?: NewTaskDraft,
/**
 * Starts the first turn in the same request (today's `submitNewTask`).
 */
initialInput?: TurnInput,
/**
 * How the session runs; absent is an interactive session (Node's defaults).
 */
session?: ThreadSessionOptions, };

export type ThreadStartResponse = { thread: ThreadSummary, turn?: TurnStartResponse, };

export type ThreadStartedParams = { thread: ThreadSummary, };

/**
 * The runtime projection of one thread (today's `DesktopSessionState` fields,
 * grouped as the thread-feed notifications of P §5.1 carry them).
 */
export type ThreadState = { title?: string, runtime?: ThreadRuntime, route?: ThreadRoute, context?: ThreadContext, todo?: JsonValue, goal?: JsonValue, queued?: Array<JsonValue>, quotaResume?: QuotaResume, agents?: ThreadAgents, shellJobs?: JsonValue, workflow?: ThreadWorkflow, workspace?: JsonValue, approvals?: ThreadApprovals, promptRestore?: PromptRestore,
/**
 * In-flight or settled undo operation state and receipt (`thread/pendingUndo/updated`).
 */
pendingUndo?: PendingUndoState,
/**
 * What an undo preview's token covers on the thread, as one opaque value (`thread/undoScope/updated`): a preview
 * taken under another value is stale.
 */
undoScope?: string,
/**
 * The thread's stored log is damaged: it takes no write, or the model context cannot be read whole (`thread/damage/updated`);
 * absent on a thread whose damage keeps nothing from it.
 */
damage?: ThreadDamage, providerAccountChange?: ProviderAccountChange, remoteEnabled?: boolean,
/**
 * The setup tool's desktop request, from the notice until it is claimed or its claim window
 * ends.
 */
setupUiRequest?: SetupUiRequest,
/**
 * A group room log's view while the room runs (`thread/roomView/updated`).
 */
roomView?: ThreadRoomView,
/**
 * The composer's Up-arrow recall (today's `promptHistoryList`, Node's merged list): the
 * thread's user prompts over the whole transcript plus the per-folder saved prompt
 * history of its cwd, newest first, trimmed, at most `PROMPT_HISTORY_LIMIT` (50), one
 * entry per whitespace-collapsed text.
 */
promptHistoryList?: Array<string>, };

export type ThreadStatus = { "type": "notLoaded" } | { "type": "idle" } | { "type": "systemError" } | { "type": "active", activeFlags: Array<ThreadActiveFlag>, };

export type ThreadStatusChangedParams = { threadId: ThreadId, status: ThreadStatus, };

/**
 * One list row (today's `DesktopSessionSummary`), live on the app feed as
 * `thread/summary/updated`.
 */
export type ThreadSummary = { id: ThreadId, preview: string, title: string, updatedAt: number, messageCount: number, cwd: string,
/**
 * Today's `DesktopSessionClassification`.
 */
classification: JsonValue, projectPath?: string, status?: ThreadStatus, parentThreadId?: ThreadId,
/**
 * Inherit source (`inheritedFromSessionId` today).
 */
forkedFromId?: ThreadId, agentSession?: boolean, activityAt?: number, incomingTail?: number[], compactCount?: number, readMessageCount?: number, readRevision?: number,
/**
 * When the last turn ended that left nothing to read, nobody having asked it anything.
 */
quietEndedAt?: number,
/**
 * When the last other turn ended.
 */
newsEndedAt?: number, working?: boolean, leadWorking?: boolean, agentWorking?: boolean, awaitingApproval?: boolean, awaitingQuestion?: boolean, archived?: boolean, favorite?: boolean, agentHome?: string, agentDeleted?: boolean, taskAgent?: string, handedBy?: Array<string>, taskFrom?: string, readWith?: ThreadId, sessionMode?: string,
/**
 * Today's `DesktopAgentRoomSummary`.
 */
agentRoom?: JsonValue, lastMessagePreview?: string,
/**
 * Today's `RoutineProvenance`.
 */
lastMessageRoutine?: JsonValue, sourceType?: string, sourceName?: string, provider?: string, model?: string, createdAt?: number,
/**
 * Today's `DesktopSessionWorkspace`.
 */
workspace?: JsonValue, };

export type ThreadSummaryUpdatedParams = { thread: ThreadSummary, };

/**
 * Params of `thread/switchContext`.
 */
export type ThreadSwitchContextParams = { opId: OpId, threadId?: ThreadId, input?: JsonValue, };

/**
 * `thread/transcript/changed`: a transcript event of the positioned projection, in one of two forms.
 *
 * Without `change` it is a feed frame with a seq of its own: the place of a frame that tells every other
 * subscription a record's rows, with whatever that frame carries beside the transcript. It never carries a row.
 *
 * With `change` it is a stored record's unit, sent to the subscriptions whose grants hold the record and to no
 * other, once the record is stored and whenever it then reads differently. It takes no seq of its own: it stands at
 * `atFeedPosition`, as `thread/window/changed` does.
 */
export type ThreadTranscriptChangedParams = { threadId: ThreadId,
/**
 * The lineage the change belongs to; ranges of another one do not hold it.
 */
lineage: number, turnId?: TurnId, change?: TranscriptChange,
/**
 * Present with `change`: the feed position the change stands at.
 */
atFeedPosition?: FeedPosition,
/**
 * As on `item/completed`.
 */
roomView?: ThreadRoomView | null, };

export type ThreadTurnsListParams = { threadId: ThreadId, cursor?: string, limit?: number, sortDirection?: SortDirection, itemsView?: boolean, };

export type ThreadTurnsListResponse = { data: Array<Turn>, nextCursor?: string, };

/**
 * Params of `thread/undo/abandon`: explicitly abandon a pending undo operation by `opId`.
 */
export type ThreadUndoAbandonParams = { threadId: ThreadId, opId: OpId, };

/**
 * Params of `thread/undo`: a fresh undo names `position`, `previewToken`, `mode` and `opId`;
 * a retry or replay of an existing pending/settled operation identifies it by `opId` alone (`previewToken`,
 * `position`, and `mode` may be omitted).
 */
export type ThreadUndoParams = { threadId: ThreadId, position?: string, previewToken?: string, mode?: UndoMode, opId: OpId, forceAllModified?: boolean, forcePaths?: Array<string>, };

/**
 * Params of `thread/undo/preview`: target prompt occurrence only; paths, checkpoints and cut ordinals are core-owned.
 */
export type ThreadUndoPreviewParams = { threadId: ThreadId, position: string, };

export type ThreadUndoPreviewResponse = {
/**
 * Canonical prompt occurrence (`meta.ext.historyPosition`).
 */
position: string,
/**
 * Opaque scope token passed back to `thread/undo`.
 */
previewToken: string, removedTurns: number, removedMessages: number,
/**
 * Queued user messages that will be cancelled and discarded if this undo commits.
 */
discardedQueuedMessages: UndoDiscardedQueuedMessages,
/**
 * Deduplicated final per-path classification across all removed turns (`notRevertable` > `revertable` > `alreadyReverted`).
 */
files: Array<UndoTurnFile>, turns: Array<UndoTurnFiles>, stoppedWork: UndoStoppedWork, fixedLimitations: Array<UndoLimitation>,
/**
 * Scopes not recorded for one or more turns in the undo range, paired with why.
 */
notCoveredScopes?: Array<UndoNotCoveredScope>, choices: Array<UndoChoiceAvailability>, };

export type ThreadUndoResponse = { outcome: UndoOutcome, removedTurns: number, removedMessages: number, revertedFiles: number, cutPosition?: UndoCutPosition, restoredPrompt?: UndoPromptOffer,
/**
 * Files a committed undo left unreverted: those excluded from the revert (see
 * `unreverted_refusals` for why), or, when a post-cut `NeedsAttention` undo was unlocked by
 * accepting the workspace as-is, those not reverted or whose state could not be verified.
 */
unrevertedPaths?: Array<string>,
/**
 * Structured per-reason exclusions for paths left untouched by a committed undo.
 */
unrevertedRefusals?: Array<UndoRefusal>,
/**
 * True when a post-cut `NeedsAttention` undo was unlocked while workspace file state could not
 * be verified (for example missing/corrupt manifest, root identity change, or classification
 * failure); `reverted_files` is `0` and `unreverted_paths` names the covered files.
 */
filesStateUnknown?: boolean,
/**
 * Scopes not recorded for one or more turns reverted by a committed undo, paired with why.
 */
notCoveredScopes?: Array<UndoNotCoveredScope>,
/**
 * Hand-edited files force-restored by a committed undo, paired with the checkpoints (oldest
 * first) that reapply their pre-undo edits.
 */
forcedFiles?: Array<UndoForcedFile>, };

export type ThreadValueParams = { threadId: ThreadId, value: JsonValue, };

/**
 * `thread/window/changed`: the ranges a positioned subscription holds from `atFeedPosition` on. It sits in the
 * subscription's lane at that position, as a snapshot does: every frame through it was delivered by the ranges
 * before, every later one by these. Its feed stamp is `atFeedPosition`, which it does not advance.
 */
export type ThreadWindowChangedParams = { threadId: ThreadId, subscriptionId: SubscriptionId,
/**
 * The `thread/window/set` this answers; absent when the core changed the ranges (a lineage change).
 */
requestId?: string, windowVersion: number, lineage: number, atFeedPosition: FeedPosition,
/**
 * Every range held now; one held before with the same `id` and not in `added` is unchanged.
 */
ranges: Array<WindowRange>,
/**
 * The ids of ranges no longer held. Their rows may be dropped now; no row body is sent for them.
 */
removed: Array<string>, added: Array<WindowAdded>, followTail: boolean, };

/**
 * `thread/window/set`. A range held and not named in `want` is released. The call returning grants nothing and
 * releases nothing: rows are dropped when `thread/window/changed` says so.
 */
export type ThreadWindowSetParams = { threadId: ThreadId, subscriptionId: SubscriptionId,
/**
 * The `windowVersion` whose ranges `want` was made from; another version standing refuses the call.
 */
baseWindowVersion: number, requestId: string, want: WindowWant, };

export type ThreadWindowSetResponse = { requestId: string, };

export type ThreadWorkflow = { workflow?: JsonValue, orchestrationMode?: OrchestrationMode, pendingWorkflowSwitch?: boolean, pendingOrchestrationModeSwitch?: boolean, };

/**
 * Params of `tidy/getTidyEngineStatus`.
 */
export type TidyGetTidyEngineStatusParams = { threadId?: ThreadId, };

/**
 * Params of `tidy/getTidyInstallStatus`.
 */
export type TidyGetTidyInstallStatusParams = { threadId?: ThreadId, };

export type TokenUsageUpdatedParams = { threadId: ThreadId, usage: JsonValue, };

/**
 * What an aggregate tool card (`aggregate: true`, name `__aggregate__`) adds.
 */
export type ToolAggregate = {
/**
 * The calls the card folds, in order.
 */
callIds: Array<string>,
/**
 * First-seen order of the `categories` keys (`args.categoryOrder`).
 */
categoryOrder: Array<string>, categories: { [key in string]?: AggregateCategory }, doneCategories: { [key in string]?: AggregateCategory }, completedCount: number, };

/**
 * Mixdog's `ToolApprovalDecision` without `device`: the core stamps the
 * device from the answering connection (P §8.1). The result type of every
 * approval server request.
 */
export type ToolApprovalDecision = { approved: boolean, reason?: string,
/**
 * `ask_user` answers aligned with the questions; `null` = unanswered.
 */
answers?: Array<QuestionAnswer | null>,
/**
 * `ask_user`: the composer message that answered the question; `instead`: the person's words.
 */
reply?: string,
/**
 * Human-in-the-loop response; a secret value never travels here (`approval/provideSecret`).
 */
response?: HumanGateResponse,
/**
 * edit-and-approve: the edited text of the request's editable fields.
 */
editedArgs?: { [key in string]?: string }, remember?: ApprovalRemember,
/**
 * Permission requests: the chosen scope id.
 */
scope?: string, };

export type ToolApprovalKind = "shell" | "patch" | "mcp" | "builtin" | "outbound" | "humanGate";

export type ToolApprovalRequestParams = { kind: ToolApprovalKind, tool: string,
/**
 * The card content (tool input, editable fields, reason).
 */
request: JsonValue, threadId: ThreadId, turnId?: TurnId, itemId?: ItemId,
/**
 * Top-level chat that shows a sub-agent's request.
 */
surfaceThreadId?: ThreadId,
/**
 * Delegation chain from the surface thread to the asking thread.
 */
chain?: Array<ThreadId>, requestedAt: number, expiresAt?: number,
/**
 * Per-surface presentation order; the lowest is the active card (P §8.5).
 */
order: number, };

/**
 * How the last approval of a thread ended (today's `toolApprovalResult`).
 */
export type ToolApprovalResult = { id: string, approved: boolean, device: string, at: number, expired?: boolean, withdrawn?: boolean, interrupted?: boolean,
/**
 * `ask_user` answers aligned with the questions; `null` = unanswered.
 */
answers?: Array<QuestionAnswer | null>,
/**
 * `ask_user`: the composer message that answered the question.
 */
reply?: string, };

export type ToolBatchPhase = "started" | "completed";

/**
 * `thread/toolBatch/updated`: the tool calls of one model response run together (Node
 * `tool.batch.*`). Batch ids are `tool_batch_<request index>`.
 */
export type ToolBatchUpdatedParams = { threadId: ThreadId, turnId: TurnId, batchId: string, phase: ToolBatchPhase,
/**
 * On `completed`.
 */
iteration?: number,
/**
 * On `completed`: the calls the batch ran.
 */
calls?: number,
/**
 * On `completed`.
 */
durationMs?: number, };

/**
 * A model tool call (the provider's call id as received).
 */
export type ToolCallId = string;

/**
 * A result's side channel: a stable code, the missing capability names and, for a
 * `visualize` call run for another session's work, that owner session.
 */
export type ToolMeta = { code: string, missing: Array<string>, ownerSessionId?: string, };

/**
 * Value of the `toolModules` section.
 */
export type ToolModuleSettings = { instructionFiles: InstructionFilesMode, autoEffortBase: AutoEffortBase, webSearch: EnabledModule, memory: MemoryModule, git: GitModule, office: InstallableModule, tidy: InstallableModule, visualize: InstallableModule, media: InstallableModule, localProvider: LocalProviderModule, autoEffort: AutoEffortModule, autoEffortJudge?: AutoEffortJudge, };

/**
 * The size a client shows a tool's output at: its first lines lines, at most chars characters.
 */
export type ToolOutputDisplay = { chars: number, lines: number, };

/**
 * `normalizeToolProfile`'s value set.
 */
export type ToolProfile = "interactive" | "headless" | "heartbeat";

/**
 * The facts of a tool row shared by every tool-backed item variant
 * (today's `kind: 'tool'` row). `args`, `result` and `rawResult` are the
 * row's display values; the variant's own fields stay the typed call.
 */
export type ToolRun = {
/**
 * The call id tying the row to its call and result messages.
 */
callId?: string, result?: MaybeBlob<string>, rawResult?: MaybeBlob<string>, isError?: boolean, startedAt?: number, completedAt?: number, uiDiff?: MaybeBlob<string>,
/**
 * The structured side channel of a result (`toolMeta`).
 */
toolMeta?: ToolMeta, count?: number, completedCount?: number, aggregate?: ToolAggregate,
/**
 * Built by a live turn's tool cards (`turn-tool-cards.mjs`): the row reads as that turn's card, an `__aggregate__`
 * even for one call, not as the card a restore rebuilds (`mergeRestoredToolItems` merges only two or more).
 */
live?: boolean, };

/**
 * Params of `tools/toolsStatus`.
 */
export type ToolsToolsStatusParams = { threadId?: ThreadId, query?: string,
/**
 * `true`: the reply also carries `requestSnapshot`, the provider request the thread's next send
 * would carry (needs `threadId`).
 */
snapshot?: boolean,
/**
 * With snapshot: the user message the snapshot's request carries as its last turn, as the send of that message would;
 * a thread with no user turn yet cannot be encoded by every provider (Gemini refuses a request with nothing to send).
 */
snapshotUserMessage?: string, };

/**
 * What a positioned transcript change does to the rows a subscription holds. There is no "replace, or append when
 * missing": a subscription that does not hold `position` is sent no change at all.
 */
export type TranscriptChange = { "op": "insert", after?: string, unit: TranscriptUnit, } | { "op": "replace", unit: TranscriptUnit, } | { "op": "remove", position: string, };

/**
 * One stored record's rows in the positioned projection, as a page of the record reads: they travel together, oldest
 * first, with the results of the calls they opened, the archived mark, and the dividers that follow the record on its
 * last row (`meta.ext.dividersAfter`). Wherever a unit is sent (a snapshot, a range, a change) it is this one.
 */
export type TranscriptUnit = {
/**
 * The occurrence: opaque, of one lineage of this thread, the one position its record has, and a
 * `thread/items/list` cursor in either direction.
 */
position: string, items: Array<ThreadItem>,
/**
 * The occurrence's exact ordinal in its lineage's log order: what a client indexes the units it holds by. A
 * position is not made of it, and positions are never parsed or compared for order. Absent from a unit that
 * states none.
 */
ordinal?: number,
/**
 * The streamed texts the record took that `items` shows no row of, by the item ids they streamed under
 * (`item/started`, `item/agentMessage/delta`): a blank one, or any of a message whose stored text its streamed parts
 * no longer cut (a redacted one is a single row, under the first part's id). With the ids of `items` these are every
 * text the record took: a client lets go of those and of no other. Absent when there is none.
 */
texts?: Array<ItemId>, };

/**
 * Params of `transfer/abort`.
 */
export type TransferAbortParams = { transferId: TransferId, };

/**
 * Params of `transfer/authorizeRead`: the first stage of a phone's download, a grant that expires.
 */
export type TransferAuthorizeReadParams = {
/**
 * The conversation the phone names: the grant and the transfer it becomes end with it (Node's `Grant.sessionId`).
 */
sessionId: string, source: DownloadSource,
/**
 * `save`, `share` or `open`.
 */
purpose: string, };

export type TransferBeginReadParams = { source: TransferSource, };

export type TransferBeginReadResponse = { transferId: TransferId, size: number, mimeType?: string,
/**
 * Domain detail of the opened entry (today's preview/download descriptor).
 */
entry?: JsonValue, };

/**
 * Params of `transfer/beginWrite`.
 */
export type TransferBeginWriteParams = { opId: OpId, root?: string, rel?: string, size: number, name?: string, scope?: string, };

/**
 * Params of `transfer/beginZip`.
 */
export type TransferBeginZipParams = { root: string, rel: string, };

/**
 * Params of `transfer/commit`.
 */
export type TransferCommitParams = { opId: OpId, transferId: TransferId, };

/**
 * Params of `transfer/endRead`: the transfer, or the unredeemed grant, to release.
 */
export type TransferEndReadParams = { transferId: TransferId, };

/**
 * Params of `transfer/finishRead`.
 */
export type TransferFinishReadParams = { transferId: TransferId, };

/**
 * Params of `transfer/grant/mint`.
 */
export type TransferGrantMintParams = {
/**
 * The local path to describe; absent when `attachmentId` names a conversation's attachment instead.
 */
path?: string, sessionId?: JsonValue,
/**
 * A conversation's attachment (with `sessionId`), staged in the PC's temp folder and granted to that conversation.
 */
attachmentId?: JsonValue, };

/**
 * One read or write transfer.
 */
export type TransferId = string;

/**
 * Params of `transfer/readRange`.
 */
export type TransferReadRangeParams = { transferId?: TransferId, root?: string, rel?: string, offset: number, length: number,
/**
 * A phone's read names the version it leased; another is `changed`.
 */
version?: string, };

/**
 * Params of `transfer/redeemGrant`: the second stage, which consumes the grant once into a transfer.
 */
export type TransferRedeemGrantParams = { grantId: string, };

/**
 * Params of `transfer/serverDownload/begin`: the file `rel` of the server's folder `root`, copied into `downloads_dir` of this PC.
 */
export type TransferServerDownloadBeginParams = {
/**
 * The server window's connection id (the id of the link this PC holds to the server).
 */
serverId: string,
/**
 * This PC's download folder (created when missing).
 */
downloadsDir: string, root: string, rel: string, };

/**
 * The answer of `transfer/serverDownload/begin`: the download, the plain name it will take and the file's size in bytes.
 */
export type TransferServerDownloadBeginResponse = { downloadId: string, name: string, size: number, };

/**
 * Params of `transfer/serverDownload/check`: a path on this PC.
 */
export type TransferServerDownloadCheckParams = { path: string, };

/**
 * The answer of `transfer/serverDownload/finish`: where the file now is, under the first free name in the folder.
 */
export type TransferServerDownloadFinishResponse = { path: string, };

/**
 * Params of `transfer/serverDownload/step`, `/finish` and `/abort`: the download `begin` answered.
 */
export type TransferServerDownloadIdParams = { downloadId: string, };

/**
 * The answer of `transfer/serverDownload/step`: the bytes written so far, the file's size, and whether it is all here.
 */
export type TransferServerDownloadStepResponse = { received: number, size: number, done: boolean, };

/**
 * What a read transfer opens; the real path is verified after open.
 */
export type TransferSource = { "kind": "file", root: string, rel: string, } | { "kind": "localFile", path: string, } | { "kind": "mediaAsset", assetId: string, } | { "kind": "attachment", threadId: ThreadId, attachmentId: string, } | { "kind": "export", input: JsonValue, } | { "kind": "granted", accessToken: string, projectPath: string, relPath: string, };

/**
 * Params of `transfer/trash/entry`.
 */
export type TransferTrashEntryParams = { opId: OpId, path: string, rel: string, permanent?: boolean, };

/**
 * Params of `transfer/trash/info`.
 */
export type TransferTrashInfoParams = { path: string, };

/**
 * Params of `transfer/writeChunk`.
 */
export type TransferWriteChunkParams = { transferId: TransferId, offset: number, bytesB64: string, };

export type Turn = { id: TurnId, status: TurnStatus, startedAt?: number, completedAt?: number, error?: TurnError,
/**
 * The model's stop reason of the turn's final answer (Node `result.stopReason`, a provider
 * string such as `end_turn`); on a completed turn only.
 */
stopReason?: string,
/**
 * Why the turn ended where it did (Node `result.terminationReason`; `refusal` is the one
 * the headless result treats as an error); on a completed turn only.
 */
terminationReason?: string,
/**
 * The history position of the turn's oldest stored row: a `thread/items/list` cursor, read on from it or back
 * from it. Absent when none of the turn's rows is stored.
 */
startPosition?: string,
/**
 * The history position of the turn's newest stored row, as `start_position`.
 */
endPosition?: string,
/**
 * Present only when the read asked for items (`itemsView`).
 */
items?: Array<ThreadItem>, };

/**
 * One changed file carried on a sealed turn end (`TurnEndChanges.files`).
 */
export type TurnEndChangeFile = { path: string, oldPath?: string, status: TurnEndChangeStatus, additions: number, deletions: number, binary?: boolean, ignored?: boolean, outside?: boolean, outsideTools?: boolean, unmeasured?: boolean, state?: TurnEndChangeState, reason?: string, };

/**
 * One file's current review state in a turn-end change summary (`TurnEndChangeFile.state`).
 */
export type TurnEndChangeState = "applied" | "reverted";

/**
 * One file's change kind in a turn-end change summary (`TurnEndChangeFile.status`).
 */
export type TurnEndChangeStatus = "A" | "M" | "D" | "R";

/**
 * Sealed changed-file list carried on `ThreadItem::TurnEnd`.
 */
export type TurnEndChanges = { root?: string, files: Array<TurnEndChangeFile>, };

/**
 * How a turn ended (`turndone.status`).
 */
export type TurnEndStatus = "done" | "failed" | "cancelled";

/**
 * Why a turn failed: an error reason object (`{reason, …}`, P §10) and,
 * for provider failures, the typed upstream detail.
 */
export type TurnError = { message: string,
/**
 * `{reason, …typed fields}` exactly as in JSON-RPC error `data` (P §10).
 */
data: JsonValue, providerError?: ProviderErrorDetail, };

/**
 * One run: user input to final answer.
 */
export type TurnId = string;

export type TurnInput = { prompt: PromptContent, options?: SubmitOptions, };

export type TurnInterruptParams = { threadId: ThreadId,
/**
 * Absent: the thread's active turn (Node's `abortSession` named none), or, with none running, the idle stop.
 */
turnId?: TurnId,
/**
 * Rewind a submitted prompt only when the composer was empty at cancel.
 */
restorePrompt?: boolean, submissionId?: string, };

/**
 * The C0 reply (R12, amended): what Node's `abortSession` answered. A named or active turn's stop is
 * `cancelRequested: true` with its `turnId`; a thread with no active turn and no turn named is idle
 * (`cancelRequested: false`, no `turnId`), and `submissionId` then hands a queued submission back.
 */
export type TurnInterruptResponse = {
/**
 * A running turn was cancelled.
 */
cancelRequested: boolean, turnId?: TurnId,
/**
 * Node's `aborted`: the stop took a running turn.
 */
aborted: boolean,
/**
 * The prompt handed back to the composer of the device that cancelled; empty when the prompt stays in the
 * transcript, or travels to the device that sent it through `thread/promptRestore`.
 */
restoreText: string,
/**
 * The pasted images and texts of the handed-back prompt, read from the attachment store.
 */
pastedImages?: JsonValue, pastedTexts?: JsonValue,
/**
 * The pasted images and texts a queued steering prompt left unrestored, for the client to discard.
 */
discardPastedImages?: JsonValue, discardPastedTexts?: JsonValue,
/**
 * The submissions (`clientSubmissionId`) the handed-back text came from.
 */
restoredSubmissionIds: Array<string>,
/**
 * The file parts of the handed-back prompt.
 */
content?: JsonValue,
/**
 * An attachment that could not be read back (`N attachment(s) no longer available and dropped.`).
 */
notice?: string,
/**
 * `could-not-stop`: something was under way that the core could not stop. Absent otherwise, including Node's idle reply.
 */
reason?: string, };

export type TurnNotificationParams = { threadId: ThreadId, turn: Turn, };

export type TurnRetryFailedParams = { threadId: ThreadId, opId: OpId, turnKey: string, };

/**
 * Closed refusal/conflict cause for per-turn change card undo/reapply (`mixdog-core-review`).
 */
export type TurnReviewErrorCode = "changedAfterTurn" | "fileMissing" | "fileAlreadyExists" | "conflict" | "notARepo" | "rootUnavailable" | "patchUnavailable" | "invalidPatch" | "turnRunning" | "recordMissing" | "staleRevision" | "notInTurn" | "alreadyInState" | "notRevertable" | "stateUnknown" | "stateWriteFailed" | "invalidRequest";

export type TurnStartParams = { threadId: ThreadId, opId: OpId, input: TurnInput, };

/**
 * `turn/start` answers once the input is a turn or a queued entry (X9).
 */
export type TurnStartResponse = { "kind": "started", turnId: TurnId, } | { "kind": "queued", queuedId: QueuedId, };

export type TurnStatus = "inProgress" | "completed" | "interrupted" | "failed";

export type TurnSteerParams = { threadId: ThreadId,
/**
 * Absent: the core steers the thread's active turn (today's `prioritizeQueued` names none).
 */
expectedTurnId?: TurnId, queuedId: QueuedId, };

/**
 * Fixed C0 reply (R12).
 */
export type TurnSteerResponse = {
/**
 * Always `true`.
 */
accepted: boolean, queuedId: QueuedId, };

/**
 * "Send now" on a queued message: the turn the user saw running ends taken over by that message, and the message starts
 * the next turn. One command: the thread decides it in one step against the turn that runs and the queue as they are then.
 */
export type TurnTakeoverParams = { threadId: ThreadId,
/**
 * The takeover's own id, the same for every send of it: a repeat is answered the first one's receipt.
 */
opId: OpId,
/**
 * The turn the user saw running. Any other turn, the one running now included, is left alone.
 */
turnId: TurnId,
/**
 * The queued message: its queue id, or the submission it answers (`clientSubmissionId`).
 */
queuedId: QueuedId, };

/**
 * The receipt of a takeover: what was decided, and what became of the message. A refusal changed nothing: no turn was
 * stopped, and nothing of the turn running now (its tools, approvals and background jobs) was touched.
 */
export type TurnTakeoverResponse = { "kind": "accepted",
/**
 * The turn the request named.
 */
turnId: TurnId,
/**
 * The message's queue id.
 */
queuedId: QueuedId,
/**
 * The submission the message answers (`clientSubmissionId`), which the row of the turn it starts carries.
 */
submissionId?: string,
/**
 * The takeover asked the named turn to stop for the message. False: that turn was already at its end and was left
 * to finish (taken as the next turn, no interruption).
 */
interruptRequested: boolean,
/**
 * Always `successor`.
 */
message: TakeoverMessage,
/**
 * The pasted images and texts of the taken-over turn's prompt, which is not handed back, for the client to discard.
 */
discardPastedImages?: JsonValue, discardPastedTexts?: JsonValue, } | { "kind": "refused",
/**
 * The turn the request named.
 */
turnId: TurnId,
/**
 * The message as the request named it.
 */
queuedId: QueuedId, reason: TakeoverRefusal, message: TakeoverMessage, };

/**
 * Client notification `ui/newTab/created` (UI → core): the pane created the tab that request
 * `openRequestId` (a `ui/openRequested` visualize open with `openUrl`) asked for, and this is
 * the page's agent-facing id (`p…`), Node's `watchNewTab(...).page`.
 *
 * Semantics, from `main/browser/new-tab-waiters.ts`: the core starts waiting when it publishes
 * the open and answers the agent's `open` with this page id. Only a report whose `sessionId`
 * and `openRequestId` both match the pending open settles it, once; a tab nobody named (the
 * user's "+"), another request's tab or a different session's says nothing about it. There is
 * no negative report: a pane that drops or replaces the request sends nothing, so the wait
 * ends with no page id after 3000 ms, or when the open is cancelled, a new open reuses the
 * request id, or the session's browser is released. With no page id the agent is told to find
 * the page with the browser tool's `list_tabs`.
 */
export type UiNewTabCreatedParams = { sessionId: string, openRequestId: string, pageId: string, };

/**
 * `DesktopBrowserOpenRequest` (`shared/contract-browser.ts`).
 */
export type UiOpenBrowser = { sessionId: string,
/**
 * `false` creates or retains the surface without opening the session dock.
 */
reveal?: boolean,
/**
 * Hide only: never create or release pages; overrides `reveal`.
 */
hide?: boolean,
/**
 * A takeover hand-off: the user must act on the page, so the panel opens even where closed.
 */
handoff?: boolean,
/**
 * An agent's `open`: the page it showed (session-local id `p…`).
 */
tabId?: string, title?: string,
/**
 * An agent's `open` that failed, and why: nothing is revealed for it.
 */
error?: string, };

/**
 * App-feed event (`desktop-services.md` §12.4): the core asks attached UIs to open something.
 * One variant per Node flow it replaces: `browser-open-requested`, `terminal-run-requested`
 * and the visualize open (`visualize/open-actions.ts`).
 */
export type UiOpenRequestedParams = { "kind": "browser" } & UiOpenBrowser | { "kind": "terminal" } & UiOpenTerminal | { "kind": "visualize" } & UiOpenVisualize;

/**
 * `DesktopTerminalRunRequest` (`shared/terminal-command.ts`): the `terminal` tool ran a command
 * in one of the session's terminals.
 */
export type UiOpenTerminal = { sessionId: string,
/**
 * The terminal the command went to. (The spec's §6.3 sketch calls it
 * `tabId`; Node's request, which this follows, calls it `terminalId`.)
 */
terminalId?: string,
/**
 * Every terminal the core runs for the session: tabs the device lacks are added quietly.
 */
tabs?: Array<UiTerminalTab>, };

/**
 * The visualize open: a web URL handed to the session's browser panel (`openUrl`), or a
 * revealed tab (`reveal`, `tab`), as `DesktopVisualizeEvent` carries them.
 */
export type UiOpenVisualize = { sessionId: string, openUrl?: string,
/**
 * With `openUrl`: names the request, so the browser tab the pane creates reports back to
 * the agent's open (`ui/newTab/created`) and no other tab does.
 */
openRequestId?: string,
/**
 * An agent open or content update: bring the panel up on this tab.
 */
tab?: string, reveal?: boolean, };

/**
 * `ui/providerModels/changed` (app feed) and `ui/providerModels/announce`: Node's `provider-models-changed` desktop
 * event `{origin}` (ipc-state-bridge.ts:113, remote-relay-push-lanes.ts:53).
 */
export type UiProviderModelsChangedParams = { origin: string, };

/**
 * The size of the refused frame and the relay's ceiling, each null when the relay reported none.
 */
export type UiRelayPayloadRefusedParams = { bytes: number | null, limit: number | null, };

/**
 * Client notification `ui/screenSessions/changed` (UI → core): the sessions the user is looking
 * at right now. Node asks `isSessionOnScreen(sessionId)` (`screen-sessions.ts`) at each
 * delivery: true only while the window is visible, not minimized and focused, and its page
 * reports painting that session. The host applies those window conditions itself, so this is
 * the effective set: empty while the window is hidden, minimized or unfocused, or its page is
 * gone (reload, navigation, renderer crash). It is a full replacement, sent on every change of
 * the set (a report from the page, focus, blur, minimize, hide, show) and once when the UI
 * attaches. The core treats a session as on screen only while it is in the latest set, and
 * treats a detached UI as an empty set. No response.
 *
 * A paired phone sends the same notification over its relay connection, with its page
 * visibility and app foreground applied. `browserId` is the id its direct Web Push
 * subscription is keyed by (Node's `setForeground(visible, browserId)`): at most 64 UTF-16
 * units, kept until the phone states another, and ignored on every connection that is not a
 * relay connection.
 *
 * On a relay connection two more optional fields carry what Node's phone sent as `setForeground`
 * and `setVisualizePanels`: `foreground` (false = the app is backgrounded; a connection starts in
 * the foreground) and `visualizeSessionIds` (the sessions whose visualize panel the page shows;
 * none until stated). Each is kept until the phone states another, and ignored on every
 * connection that is not a relay connection. A paired phone counts as viewing a session's
 * visualize panel (`hostState` key `remoteViewing`) only while attached, in the foreground and
 * with that session in `visualizeSessionIds` (Node's `clientViewsSessionLane`).
 */
export type UiScreenSessionsChangedParams = {
/**
 * Absent only from a paired phone stating one of the other fields alone (Node's `setForeground` or `setVisualizePanels`):
 * its last set stays. A UI's notification without it changes nothing.
 */
sessionIds?: Array<string>, browserId?: string, visualizeSessionIds?: Array<string>, foreground?: boolean, };

/**
 * `ui/settings/changed` (app feed) and `ui/settings/announce`: Node's `settings-changed` desktop event, which reached
 * the windows and every paired device (ipc-state-bridge.ts:114, remote-relay-push-lanes.ts:54).
 */
export type UiSettingsChangedParams = { scope: SettingsScope, };

/**
 * `DesktopTerminalRunTab`.
 */
export type UiTerminalTab = { id: string,
/**
 * Tab number within the session (1 = the session's first terminal).
 */
tab: number, shell?: string, cwd?: string | null, };

/**
 * Closed reason code for [`UndoOutcome::Abandoned`].
 */
export type UndoAbandonReason = "userAbandoned" | "interruptedBeforeApply" | "interruptedRolledBack" | "noFileChanges" | "noRevertableFiles" | "fileChanged" | "unsafeReplacement" | "unsupportedFilesystem" | "filesNotRevertable";

/**
 * One background shell job or agent task blocking an undo, with its human label beside its id.
 */
export type UndoAttentionJob = { id: string, label: string, kind?: UndoWorkKind, };

/**
 * Closed reason code for [`UndoOutcome::NeedsAttention`].
 */
export type UndoAttentionReason = "backgroundWorkNotStopped" | "fileConflict" | "unsafeReplacement" | "unsupportedFilesystem" | "filesNotRevertable" | "rollbackConflict" | "unexpectedFileState" | "rootChanged" | "manifestMissing" | "manifestCorrupt" | "operationalError";

export type UndoChoiceAvailability = { mode: UndoMode, available: boolean, reasons: Array<UndoChoiceReason>, };

export type UndoChoiceReason = "noFileChanges" | "noRevertableFiles" | "someFilesNotRevertable" | "reviewUnsealed" | "pendingUndo" | "storageIndeterminate" | "unsupportedFilesystem" | "unsupported";

/**
 * Where a committed undo cut the conversation, durable on the receipt until the next turn starts.
 */
export type UndoCutPosition = {
/**
 * Displayed item id after which the conversation now ends (`None` when cut back to an empty transcript).
 */
afterItemId?: ItemId,
/**
 * Turn id of the last remaining turn before the cut (`None` when cut back to an empty transcript).
 */
afterTurnId?: TurnId, };

/**
 * Queued user messages at or after the undo cut that committing the undo will discard.
 */
export type UndoDiscardedQueuedMessages = { count: number, texts: Array<string>, };

/**
 * Closed operational error code for `thread/undo` / `thread/undo/abandon` and pending-undo guards.
 */
export type UndoErrorCode = "undoPending" | "undoNotPending" | "undoAlreadyCut" | "undoCancelled";

export type UndoFileReason = "recordMissing" | "reviewUnsealed" | "reviewStateUnknown" | "outsideRoot" | "binaryOrOversized" | "changedByUser" | "patchMismatch" | "renameDestinationExists" | "missingFingerprint" | "inherited" | "rootUnavailable" | "rootMismatch" | "unsupportedFilesystem" | "unsafeReplacement" | "invalidOperation";

export type UndoFileState = "revertable" | "alreadyReverted" | "notRevertable";

/**
 * One hand-edited file force-restored by a committed undo, paired with the checkpoints (oldest
 * first) whose reapply puts those pre-undo edits back.
 */
export type UndoForcedFile = { path: string, checkpoints?: Array<string>, };

/**
 * Closed reason why a target message is not eligible for `thread/undo/preview` or `thread/undo`.
 */
export type UndoIneligibleCode = "pendingQueue" | "notUserPrompt" | "noLiveOccurrence" | "notTurnStart" | "midTurnSteer" | "syntheticGitRequest" | "roomRow" | "wake" | "agentAuthored" | "synthetic";

export type UndoLimitation = "shellSideEffects" | "externalSideEffects" | "gitHistory" | "outOfWorkspaceChanges";

export type UndoMode = "conversationAndFiles" | "conversationOnly";

/**
 * Closed reason why a workspace scope was not recorded for a turn.
 */
export type UndoNotCoveredReason = "sharedFolder";

/**
 * A scope not covered for one or more turns in an undo preview or committed receipt, paired with why.
 */
export type UndoNotCoveredScope = { scope: UndoNotCoveredScopeKind, reason: UndoNotCoveredReason, };

/**
 * Scope of workspace activity not recorded for one or more turns in an undo range.
 */
export type UndoNotCoveredScopeKind = "commandChanges";

export type UndoOutcome = { "kind": "committed" } | { "kind": "abandoned", reason: UndoAbandonReason, detail?: string, paths?: Array<string>, refusals?: Array<UndoRefusal>, } | { "kind": "needsAttention", reason: UndoAttentionReason, paths: Array<string>, refusals?: Array<UndoRefusal>, jobIds: Array<string>, jobs: Array<UndoAttentionJob>, detail?: string, } | { "kind": "scopeChanged" };

/**
 * Restored prompt offer handed back by a committed undo, scoped to the confirming device and operation.
 */
export type UndoPromptOffer = { opId: OpId, device: string, text: string, pastedTexts: { [key in string]?: PastedText }, pastedImages: { [key in string]?: PromptAttachment }, attachments: Array<PromptPart>, notice?: string, };

/**
 * One closed-code refusal cause carried on `UndoOutcome::Abandoned` or `UndoOutcome::NeedsAttention`.
 */
export type UndoRefusal = { reason: UndoFileReason, paths: Array<string>, detail?: string, };

export type UndoStoppedWork = { runningTurn?: UndoStoppedWorkItem, agentTasks: Array<UndoStoppedWorkItem>, shellJobs: Array<UndoStoppedWorkItem>, };

export type UndoStoppedWorkItem = { id: string, label: string, };

export type UndoTurnFile = { path: string, oldPath?: string, state: UndoFileState, reason?: UndoFileReason, forceRestorable?: boolean, };

export type UndoTurnFiles = { turnId: TurnId,
/**
 * 1-based ordinal of this turn within the undo preview plan (oldest removed turn is 1).
 */
ordinal?: number, label?: string, state?: UndoFileState, reason?: UndoFileReason, files: Array<UndoTurnFile>, };

/**
 * Kind of background work listed in [`UndoAttentionJob`].
 */
export type UndoWorkKind = "agentTask" | "shellJob";

/**
 * Params of `update/checkForUpdate`.
 */
export type UpdateCheckForUpdateParams = { opId: OpId, threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `update/desktop/command` (any client → core).
 */
export type UpdateDesktopCommandParams = { opId: OpId, action: UpdaterAction,
/**
 * `install` only: the user confirmed installing past running agent tasks (Node's relay `showDesktopUpdate`
 * argument, remote-methods.ts:1062-1063), passed on to the host as `host/update/command`'s `confirmed`.
 */
confirmed?: boolean, };

/**
 * Params of `update/getUpdateStatus`.
 */
export type UpdateGetUpdateStatusParams = { threadId?: ThreadId, };

/**
 * Params of `update/runUpdateNow`.
 */
export type UpdateRunUpdateNowParams = { opId: OpId, threadId?: ThreadId, };

export type UpdaterAction = "check" | "install";

/**
 * Params of `usage/getUsageDashboard`.
 */
export type UsageGetUsageDashboardParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `usage/getUsageRequests`.
 */
export type UsageGetUsageRequestsParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * Params of `usage/getUsageStats`.
 */
export type UsageGetUsageStatsParams = { threadId?: ThreadId, options?: JsonValue, };

/**
 * One input element of a user message.
 */
export type UserInput = { "type": "text", text: string, } | { "type": "attachment", blob: BlobDescriptor, filename?: string, original?: BlobDescriptor, } | { "type": "pastedText", text: MaybeBlob<string>, filename?: string, };

export type UserInputRequestParams = {
/**
 * `ask_user` questions (including room hand-off questions).
 */
questions: Array<JsonValue>, threadId: ThreadId, turnId?: TurnId, itemId?: ItemId,
/**
 * Top-level chat that shows a sub-agent's request.
 */
surfaceThreadId?: ThreadId,
/**
 * Delegation chain from the surface thread to the asking thread.
 */
chain?: Array<ThreadId>, requestedAt: number, expiresAt?: number,
/**
 * Per-surface presentation order; the lowest is the active card (P §8.5).
 */
order: number, };

/**
 * Who and what a user row came from, beyond its content.
 */
export type UserRowDetails = {
/**
 * What the message is; absent for a typed prompt.
 */
source?: MessageSource, routineTrigger?: RoutineTrigger,
/**
 * The request of a `held-request` message; the client's row carries it as `heldRequest`.
 */
heldRequest?: HeldRequest,
/**
 * The sender (`lead` for the user's Lead session).
 */
sender?: string,
/**
 * The bot that sent the message (a bot's `session send`).
 */
fromAgent?: string,
/**
 * The session that sent the message, when another one did.
 */
fromSession?: string,
/**
 * That session's title as it was then, or the sending bot's name; absent without one.
 */
fromName?: string,
/**
 * Delivered into the running turn (steering): the row's read mark.
 */
steered?: boolean,
/**
 * A person typed it, as its submission recorded (`meta.transcript.typed`): its text is shown as it is. A row without it may
 * be runtime text, which a client hides by its look.
 */
typed?: boolean,
/**
 * Every submission a merged queued batch delivered as this turn.
 */
submissionIds: Array<string>,
/**
 * The executions a woken batch delivered; `null` keeps the position of an entry that named none.
 */
consumedExecutionIds: Array<string | null>,
/**
 * The completions a woken batch of several delivered, each located in the row's text (see [`DeliveredCompletion`]).
 */
completions: Array<DeliveredCompletion>,
/**
 * Bot-to-bot chain position.
 */
hop?: number,
/**
 * The bots that handed the message on, sender last.
 */
botChain: Array<string>,
/**
 * A group-room member turn: the newest user row of the room log its prompt shows.
 */
roomRow?: string, attachments: Array<MessageAttachment>, images: Array<ImageChip>, imageRefs: Array<ImageRef>, reactions: Array<MessageReaction>, };

/**
 * One file of a virtual page: its content is `data_base64` (bytes) or `text` (UTF-8), exactly one of them.
 */
export type VirtualPageFile = {
/**
 * `/`-separated name the page requests, e.g. `index.html`, `app.js`.
 */
path: string, dataBase64?: string, text?: string,
/**
 * The `Content-Type` it is served with, e.g. `text/html; charset=utf-8`.
 */
type: string, };

/**
 * The visualize service's actions (`host/visualize/command`).
 */
export type VisualizeAction = "open" | "close" | "annotate" | "capture" | "export" | "check" | "inspect" | "act";

/**
 * The agent's mark on displayed pane `pane` (selectors and labels only).
 */
export type VisualizeAnnotation = { pane: number, selector: string, label?: string, };

/**
 * `visualize/changed` (core → one paired phone, in order): one change of the agent's visualize tabs as Node's relay pushed it
 * (`remote-relay-push-lanes.ts`, the `visualize` desktop event): `{sessionId, state (path-free), reveal, tab, updated, held,
 * heldSince, openUrl}`, the producer's effect fields exactly as it published them (`held` absent when the turn is released). An
 * event too large for one control frame arrives as ordered parts of the same notification, `{part: {id, index, count, text}}`, whose
 * texts joined are the event's JSON; the core queues all parts of an event to a phone together, so a phone has all of an event's
 * parts or none.
 */
export type VisualizeChangedParams = JsonValue;

/**
 * Params of `visualize/command`.
 */
export type VisualizeCommandParams = { action: string, input?: JsonValue, };

/**
 * An open of a finished turn whose tab had nothing left to show.
 */
export type VisualizeGoneOpen = { tab: string, call: string, };

/**
 * One thing opened in a session (open or since closed); path-free.
 */
export type VisualizeHistoryItem = { id: string, label: string, kind: VisualizeHistoryKind, versions: number,
/**
 * When it was last opened (ms since epoch).
 */
at: number, open: boolean, };

/**
 * The pane kinds and inline kinds a history entry can show, or a `split` of several.
 */
export type VisualizeHistoryKind = "html" | "document" | "pdf" | "image" | "audio" | "video" | "inline" | "mermaid" | "svg" | "chart" | "markdown" | "split";

/**
 * `VisualizeHostEvent` (`apps/desktop/src/shared/visualize.ts`), main → core: the change
 * `DesktopVisualizeEvent` carries, with host paths.
 */
export type VisualizeHostEvent = { sessionId: string, state?: VisualizeHostState, reveal?: boolean,
/**
 * With `reveal`: the tab the open or update was for.
 */
tab?: string,
/**
 * A content update of this tab.
 */
updated?: string,
/**
 * Sent while the session's agent turn runs.
 */
held?: boolean,
/**
 * With `held`: when the turn started (ms).
 */
heldSince?: number, openUrl?: string, };

/**
 * A pane with the symlink-resolved file it shows.
 */
export type VisualizeHostPane = { kind: VisualizePaneKind, label: string, target: string,
/**
 * `""` for an `inline` pane, which has no file.
 */
path: string, inline?: VisualizeInlineContent,
/**
 * What a remote client is told the target is.
 */
remoteTarget: string,
/**
 * The folder this pane's file and page assets must stay inside.
 */
root?: string, version?: number,
/**
 * Inline panes: the render id a remote client's report must carry.
 */
remoteRenderId?: string, };

/**
 * One session's tabs with their resolved files.
 */
export type VisualizeHostState = { sessionId: string, tabs: Array<VisualizeHostTab>,
/**
 * Always written; `null` when no tab is active.
 */
active: string | null, history?: Array<VisualizeHistoryItem>, goneOpens?: Array<VisualizeGoneOpen>,
/**
 * In the producer's snapshot: the session's agent turn is held now (the same fact an event states with `held`).
 */
held?: boolean,
/**
 * With `held`: when the turn started (ms).
 */
heldSince?: number, };

export type VisualizeHostTab = { id: string, label: string,
/**
 * The label a remote client sees.
 */
remoteLabel: string, revision: number,
/**
 * The working directory every pane and page asset must stay inside.
 */
cwd: string, panes: Array<VisualizeHostPane>,
/**
 * Always `true` when present.
 */
missing?: true, problems?: Array<VisualizeProblem>,
/**
 * Always `true` when present.
 */
networkAllowed?: true, versions?: Array<VisualizeVersionView>,
/**
 * The version shown instead of the live files; `null` = live.
 */
version?: number | null, compare?: boolean,
/**
 * The live files are not kept as a version. Always `true` when present.
 */
liveUnkept?: true, restoreAssets?: Array<string>,
/**
 * A data URL.
 */
thumbnail?: string, thumbnailVersion?: number,
/**
 * In place of `thumbnail`: names the picture the desktop holds of `thumbnail_version`.
 */
thumbnailId?: string,
/**
 * That picture was drawn without the outside network the page may use. Always `true` when present.
 */
thumbnailOffline?: true, annotations?: Array<VisualizeAnnotation>,
/**
 * The running turn's own tab, shown at the user's request while the turn still writes it. Always `true` when
 * present.
 */
turnWork?: true, };

/**
 * What the desktop publishes under `visualize`: the visualize service's `hostSnapshot()`
 * (every session's state, sent again on each claim) or one `publishRemote` change event.
 */
export type VisualizeHostValue = Array<VisualizeHostState> | VisualizeHostEvent | string;

export type VisualizeInlineContent = { kind: VisualizeInlineKind, source: string, title?: string,
/**
 * Always `true` when present: a device's snapshot left the source out.
 */
deferred?: true, };

/**
 * What `open` can render straight from `input.content`.
 */
export type VisualizeInlineKind = "mermaid" | "svg" | "chart" | "html" | "markdown";

export type VisualizePaneKind = "html" | "document" | "pdf" | "image" | "audio" | "video" | "inline";

/**
 * One distinct runtime problem of a tab's HTML pane; `source` is project-relative.
 */
export type VisualizeProblem = { kind: VisualizeProblemKind, message: string, source: string, line: number, count: number,
/**
 * Index of the pane (in the tab's displayed panes) it came from.
 */
pane: number, version?: number, };

export type VisualizeProblemKind = "exception" | "rejection" | "csp" | "asset-failed" | "blocked-network" | "blocked-navigation" | "load" | "console-error" | "console-warn" | "render";

/**
 * One agent turn's span (ms since epoch).
 */
export type VisualizeVersionTurn = { since: number, end: number, };

/**
 * One kept version of a tab's files (`n` counts up per tab from 1).
 */
export type VisualizeVersionView = { n: number,
/**
 * When it was kept (ms since epoch).
 */
at: number, label?: string, turns?: Array<VisualizeVersionTurn>, };

/**
 * Params of `voice/getVoiceStatus`.
 */
export type VoiceGetVoiceStatusParams = { threadId?: ThreadId, };

/**
 * Params of `voice/prepareTranscription`.
 */
export type VoicePrepareTranscriptionParams = { opId: OpId, threadId?: ThreadId, };

/**
 * Params of `voice/setVoiceVocabulary`.
 */
export type VoiceSetVoiceVocabularyParams = { opId: OpId, threadId?: ThreadId,
/**
 * The vocabulary field's lines, top priority first.
 */
terms: Array<string>, };

/**
 * Params of `voice/toggleVoice`.
 */
export type VoiceToggleVoiceParams = { opId: OpId, threadId?: ThreadId, enabled: boolean, };

/**
 * Params of `voice/transcribeAudio`.
 */
export type VoiceTranscribeAudioParams = { opId: OpId, threadId?: ThreadId, input: JsonValue, };

/**
 * `voice/transcription/cancel`: caller cancelled its in-flight `voice/transcribeAudio` request.
 */
export type VoiceTranscriptionCancelParams = { takeId?: string, };

/**
 * `voice/transcription/progress`: liveness signal while `voice/transcribeAudio` is running on the host.
 */
export type VoiceTranscriptionProgressParams = { phase: string, };

/**
 * W3C trace context carried on requests.
 */
export type W3cTraceContext = { traceparent: string, tracestate?: string, };

export type WarningParams = { message: string, threadId?: ThreadId,
/**
 * `configWarning`: the offending config path.
 */
path?: string, detail?: JsonValue, };

/**
 * Client-chosen, connection-owned watch id of `fs/watch`.
 */
export type WatchId = string;

/**
 * The contents of a range newly held, or of the part of one newly held.
 */
export type WindowAdded = {
/**
 * The [`WindowRange::id`] the units belong to.
 */
range: string,
/**
 * Oldest first, as of `atFeedPosition`.
 */
units: Array<TranscriptUnit>, };

/**
 * One end of a granted range.
 */
export type WindowEdge = { "kind": "continuation", position: string, } | { "kind": "end" };

/**
 * One window of `windowFocus`.
 */
export type WindowFocusEntry = { connectionId: string, visible: boolean, focused: boolean,
/**
 * Every session the window shows on screen (one per pane of a split view); empty when it shows none.
 */
sessionIds: Array<string>, };

/**
 * The value of `host/state/set` key `windowFocus`: every window, for the server notifier's "is it on screen" rule.
 */
export type WindowFocusValue = { windows: Array<WindowFocusEntry>, };

/**
 * A range of the transcript a subscription holds.
 */
export type WindowRange = {
/**
 * Names the range across window versions for as long as it is held.
 */
id: string, older: WindowEdge, newer: WindowEdge, };

/**
 * A range the client wants held.
 */
export type WindowRangeWant = { "at": "retain", id: string, } | { "at": "before", position: string, rows: number, } | { "at": "after", position: string, rows: number, } | { "at": "around", position: string, before: number, after: number, };

/**
 * What a subscription wants to hold: demand, which the core grants in `thread/window/changed`.
 */
export type WindowWant = { ranges: Array<WindowRangeWant>,
/**
 * Hold the newest rows and every row that arrives.
 */
followTail: boolean,
/**
 * Occurrences held wherever the ranges are (an open card, a prompt being edited).
 */
pinned: Array<string>, };

/** Params and result of every client method. */
export type ClientMethods = {
  "initialize": { params: InitializeParams; result: InitializeResponse };
  "app/subscribe": { params: AppSubscribeParams; result: AppSubscribeResponse };
  "feed/subscribe": { params: FeedSubscribeParams; result: FeedSubscribeResponse };
  "feed/unsubscribe": { params: FeedUnsubscribeParams; result: EmptyResult };
  "feed/heads": { params: FeedHeadsParams; result: FeedHeadsResponse };
  "op/status": { params: OpStatusParams; result: OpStatusResponse };
  "blob/read": { params: BlobReadParams; result: BlobReadResponse };
  "blob/put": { params: BlobPutParams; result: EmptyResult };
  "model/list": { params: ModelListParams; result: JsonValue };
  "feedback/upload": { params: FeedbackUploadParams; result: JsonValue };
  "approval/provideSecret": { params: ApprovalProvideSecretParams; result: EmptyResult };
  "shell/prompt/answer": { params: ShellPromptAnswerParams; result: ShellPromptReplyResponse };
  "shell/prompt/provideSecret": { params: ShellPromptProvideSecretParams; result: ShellPromptReplyResponse };
  "shell/prompt/act": { params: ShellPromptActParams; result: ShellPromptReplyResponse };
  "channel/call": { params: ChannelCallParams; result: JsonValue };
  "route/set": { params: RouteSetParams; result: JsonValue };
  "fast/set": { params: FastSetParams; result: JsonValue };
  "thread/start": { params: ThreadStartParams; result: ThreadStartResponse };
  "thread/resume": { params: ThreadResumeParams; result: ThreadResumeResponse };
  "thread/unsubscribe": { params: ThreadIdParams; result: EmptyResult };
  "thread/list": { params: ThreadListParams; result: ThreadListResponse };
  "thread/read": { params: ThreadReadParams; result: ThreadReadResponse };
  "thread/turns/list": { params: ThreadTurnsListParams; result: ThreadTurnsListResponse };
  "thread/items/list": { params: ThreadItemsListParams; result: ThreadItemsListResponse };
  "thread/items/read": { params: ThreadItemsReadParams; result: ThreadItemsReadResponse };
  "thread/attachment/list": { params: ThreadPageParams; result: JsonValue };
  "thread/modelMessages/list": { params: ThreadModelMessagesListParams; result: JsonValue };
  "thread/finalAnswer/read": { params: ThreadFinalAnswerReadParams; result: JsonValue };
  "thread/readState/update": { params: ThreadReadStateUpdateParams; result: JsonValue };
  "thread/search": { params: ThreadSearchParams; result: JsonValue };
  "thread/name/set": { params: ThreadNameSetParams; result: JsonValue };
  "thread/metadata/update": { params: ThreadMetadataUpdateParams; result: JsonValue };
  "thread/archive": { params: ThreadOpParams; result: JsonValue };
  "thread/unarchive": { params: ThreadOpParams; result: JsonValue };
  "thread/delete": { params: ThreadDeleteParams; result: JsonValue };
  "thread/fork": { params: ThreadForkParams; result: JsonValue };
  "thread/continueInModel": { params: ThreadContinueInModelParams; result: JsonValue };
  "thread/window/set": { params: ThreadWindowSetParams; result: ThreadWindowSetResponse };
  "thread/rewindTargets/list": { params: ThreadRewindTargetsListParams; result: ThreadRewindTargetsListResponse };
  "thread/rewind": { params: ThreadRewindParams; result: JsonValue };
  "thread/undo/preview": { params: ThreadUndoPreviewParams; result: ThreadUndoPreviewResponse };
  "thread/undo": { params: ThreadUndoParams; result: ThreadUndoResponse };
  "thread/undo/abandon": { params: ThreadUndoAbandonParams; result: ThreadUndoResponse };
  "thread/repair": { params: ThreadRepairParams; result: ThreadRepairResponse };
  "thread/clear": { params: ThreadClearParams; result: JsonValue };
  "thread/compact/start": { params: ThreadCompactStartParams; result: JsonValue };
  "thread/queue/delete": { params: ThreadQueueDeleteParams; result: JsonValue };
  "thread/approval/answerNotification": { params: ThreadApprovalAnswerNotificationParams; result: ThreadApprovalAnswerNotificationResponse };
  "thread/approval/answer": { params: ThreadApprovalAnswerParams; result: ThreadApprovalAnswerResponse };
  "thread/goal/set": { params: ThreadGoalSetParams; result: JsonValue };
  "thread/goal/clear": { params: ThreadOpParams; result: JsonValue };
  "thread/goal/control": { params: ThreadGoalControlParams; result: JsonValue };
  "thread/quotaResume/schedule": { params: ThreadOpParams; result: JsonValue };
  "thread/quotaResume/cancel": { params: ThreadOpParams; result: JsonValue };
  "thread/backgroundTerminals/terminate": { params: ThreadBackgroundTerminalParams; result: JsonValue };
  "thread/backgroundTerminals/release": { params: ThreadBackgroundTerminalParams; result: JsonValue };
  "thread/backgroundTerminals/clean": { params: ThreadOpParams; result: JsonValue };
  "thread/backgroundTerminals/output": { params: ThreadBackgroundTerminalOutputParams; result: ThreadBackgroundTerminalOutputResponse };
  "turn/start": { params: TurnStartParams; result: TurnStartResponse };
  "turn/interrupt": { params: TurnInterruptParams; result: TurnInterruptResponse };
  "turn/steer": { params: TurnSteerParams; result: TurnSteerResponse };
  "turn/takeover": { params: TurnTakeoverParams; result: TurnTakeoverResponse };
  "turn/retryFailed": { params: TurnRetryFailedParams; result: JsonValue };
  "thread/contextStatus": { params: ThreadContextStatusParams; result: JsonValue };
  "statusline/read": { params: StatuslineReadParams; result: StatuslineReadResult };
  "thread/getSessionUsage": { params: ThreadGetSessionUsageParams; result: JsonValue };
  "thread/getSessionWorktreeWork": { params: ThreadGetSessionWorktreeWorkParams; result: JsonValue };
  "thread/inheritancePreflight": { params: ThreadInheritancePreflightParams; result: JsonValue };
  "thread/listShellJobs": { params: ThreadListShellJobsParams; result: JsonValue };
  "thread/listStoppableShellJobs": { params: ThreadListStoppableShellJobsParams; result: JsonValue };
  "thread/getBranchMenu": { params: ThreadGetBranchMenuParams; result: JsonValue };
  "thread/askSide": { params: ThreadAskSideParams; result: JsonValue };
  "thread/cancelSide": { params: ThreadCancelSideParams; result: JsonValue };
  "thread/agentControl": { params: ThreadAgentControlParams; result: JsonValue };
  "thread/switchContext": { params: ThreadSwitchContextParams; result: JsonValue };
  "thread/setCwd": { params: ThreadSetCwdParams; result: JsonValue };
  "thread/setEffort": { params: ThreadSetEffortParams; result: JsonValue };
  "thread/setToolMode": { params: ThreadSetToolModeParams; result: JsonValue };
  "thread/setWorkflow": { params: ThreadSetWorkflowParams; result: JsonValue };
  "thread/setOrchestrationMode": { params: ThreadSetOrchestrationModeParams; result: JsonValue };
  "thread/setOutputStyle": { params: ThreadSetOutputStyleParams; result: JsonValue };
  "thread/revertTurnReview": { params: ThreadRevertTurnReviewParams; result: JsonValue };
  "thread/revertTurnReviewFile": { params: ThreadRevertTurnReviewFileParams; result: JsonValue };
  "thread/revertTurnChanges": { params: ThreadRevertTurnChangesParams; result: JsonValue };
  "thread/reapplyTurnChanges": { params: ThreadReapplyTurnChangesParams; result: JsonValue };
  "thread/clearSessionChangeHistory": { params: ThreadClearSessionChangeHistoryParams; result: JsonValue };
  "thread/stageAttachmentOriginal": { params: ThreadStageAttachmentOriginalParams; result: JsonValue };
  "thread/resizeImage": { params: ThreadResizeImageParams; result: JsonValue };
  "thread/imageRecovery": { params: ThreadImageRecoveryParams; result: JsonValue };
  "thread/pushNotice": { params: ThreadPushNoticeParams; result: JsonValue };
  "thread/setProgressHint": { params: ThreadSetProgressHintParams; result: JsonValue };
  "thread/rememberPromptHistory": { params: ThreadRememberPromptHistoryParams; result: JsonValue };
  "thread/restoreOlderTranscript": { params: ThreadRestoreTranscriptParams; result: JsonValue };
  "thread/restoreNewerTranscript": { params: ThreadRestoreTranscriptParams; result: JsonValue };
  "config/getSettingsSnapshot": { params: ConfigGetSettingsSnapshotParams; result: JsonValue };
  "thread/requestWorktree": { params: ThreadRequestWorktreeParams; result: JsonValue };
  "thread/mergeWorkspace": { params: ThreadMergeWorkspaceParams; result: JsonValue };
  "thread/selectBranch": { params: ThreadSelectBranchParams; result: JsonValue };
  "project/inspectProjectBranch": { params: ProjectInspectProjectBranchParams; result: JsonValue };
  "project/getProjectBranchMenu": { params: ProjectGetProjectBranchMenuParams; result: JsonValue };
  "project/getProjectConnectors": { params: ProjectGetProjectConnectorsParams; result: JsonValue };
  "project/getProjectUndoSnapshots": { params: ProjectGetProjectUndoSnapshotsParams; result: JsonValue };
  "project/listWorktrees": { params: ProjectListWorktreesParams; result: JsonValue };
  "project/previewWorktreeCleanup": { params: ProjectPreviewWorktreeCleanupParams; result: JsonValue };
  "project/selectProjectBranch": { params: ProjectSelectProjectBranchParams; result: JsonValue };
  "project/mergeProjectBranch": { params: ProjectMergeProjectBranchParams; result: JsonValue };
  "project/manageProjectBranch": { params: ProjectManageProjectBranchParams; result: JsonValue };
  "project/removeWorktree": { params: ProjectRemoveWorktreeParams; result: JsonValue };
  "project/pruneWorktrees": { params: ProjectPruneWorktreesParams; result: JsonValue };
  "project/deleteWorktree": { params: ProjectDeleteWorktreeParams; result: JsonValue };
  "project/restoreWorktree": { params: ProjectRestoreWorktreeParams; result: JsonValue };
  "project/keepWorktree": { params: ProjectKeepWorktreeParams; result: JsonValue };
  "project/setArchivedSessionWorktrees": { params: ProjectSetArchivedSessionWorktreesParams; result: JsonValue };
  "project/setProjectConnectorEnabled": { params: ProjectSetProjectConnectorEnabledParams; result: JsonValue };
  "project/clearProjectUndoSnapshots": { params: ProjectClearProjectUndoSnapshotsParams; result: JsonValue };
  "agent/agentDefinitionPresence": { params: AgentAgentDefinitionPresenceParams; result: JsonValue };
  "agent/archivedAgentIdentities": { params: AgentArchivedAgentIdentitiesParams; result: JsonValue };
  "agent/getAgentDefinition": { params: AgentGetAgentDefinitionParams; result: JsonValue };
  "agent/getAgentAvatarImage": { params: AgentGetAgentAvatarImageParams; result: JsonValue };
  "agent/getAgentConnectors": { params: AgentGetAgentConnectorsParams; result: JsonValue };
  "agent/getAgentAlwaysAllowedTools": { params: AgentGetAgentAlwaysAllowedToolsParams; result: JsonValue };
  "agent/getAgentConnectorTools": { params: AgentGetAgentConnectorToolsParams; result: JsonValue };
  "agent/getAgentPermissions": { params: AgentGetAgentPermissionsParams; result: JsonValue };
  "agent/getLeadPersona": { params: AgentGetLeadPersonaParams; result: JsonValue };
  "agent/getLeadAgentBody": { params: AgentGetLeadAgentBodyParams; result: JsonValue };
  "agent/getLeadStatus": { params: AgentGetLeadStatusParams; result: JsonValue };
  "agent/getLeadHomeRoute": { params: AgentGetLeadHomeRouteParams; result: JsonValue };
  "agent/getLeadAppearance": { params: AgentGetLeadAppearanceParams; result: JsonValue };
  "agent/saveAgentDefinition": { params: AgentSaveAgentDefinitionParams; result: JsonValue };
  "agent/deleteAgentDefinition": { params: AgentDeleteAgentDefinitionParams; result: JsonValue };
  "agent/restoreAgentDefinition": { params: AgentRestoreAgentDefinitionParams; result: JsonValue };
  "agent/resetAgentDefinition": { params: AgentResetAgentDefinitionParams; result: JsonValue };
  "agent/purgeAgentDefinition": { params: AgentPurgeAgentDefinitionParams; result: JsonValue };
  "agent/setAgentConnectors": { params: AgentSetAgentConnectorsParams; result: JsonValue };
  "agent/setAgentConnectorEnabled": { params: AgentSetAgentConnectorEnabledParams; result: JsonValue };
  "agent/setAgentConnectorToolPermission": { params: AgentSetAgentConnectorToolPermissionParams; result: JsonValue };
  "agent/setAgentPermission": { params: AgentSetAgentPermissionParams; result: JsonValue };
  "agent/recordAgentApprovalAudit": { params: AgentRecordAgentApprovalAuditParams; result: JsonValue };
  "agent/saveLeadPersona": { params: AgentSaveLeadPersonaParams; result: JsonValue };
  "agent/saveLeadAgentBody": { params: AgentSaveLeadAgentBodyParams; result: JsonValue };
  "agent/setLeadCreated": { params: AgentSetLeadCreatedParams; result: JsonValue };
  "agent/saveLeadIdentity": { params: AgentSaveLeadIdentityParams; result: JsonValue };
  "agent/setLeadAppearance": { params: AgentSetLeadAppearanceParams; result: JsonValue };
  "config/getBotOrder": { params: ConfigGetBotOrderParams; result: BotOrder };
  "config/setBotOrder": { params: ConfigSetBotOrderParams; result: BotOrder };
  "agent/home/open": { params: AgentHomeOpenParams; result: JsonValue };
  "agent/home/reset": { params: AgentHomeResetParams; result: JsonValue };
  "agent/memory/list": { params: AgentMemoryListParams; result: JsonValue };
  "agent/memory/delete": { params: AgentMemoryDeleteParams; result: JsonValue };
  "agent/pool/list": { params: AgentPoolListParams; result: JsonValue };
  "room/create": { params: RoomCreateParams; result: JsonValue };
  "room/update": { params: RoomUpdateParams; result: JsonValue };
  "room/continue": { params: RoomContinueParams; result: JsonValue };
  "room/leave": { params: RoomLeaveParams; result: JsonValue };
  "room/send": { params: RoomSendParams; result: JsonValue };
  "room/reset": { params: RoomResetParams; result: JsonValue };
  "room/remove": { params: RoomRemoveParams; result: JsonValue };
  "instructions/listInstructionFiles": { params: InstructionsListInstructionFilesParams; result: JsonValue };
  "instructions/getInstructionFile": { params: InstructionsGetInstructionFileParams; result: JsonValue };
  "instructions/saveInstructionFile": { params: InstructionsSaveInstructionFileParams; result: JsonValue };
  "instructions/resetInstructionFile": { params: InstructionsResetInstructionFileParams; result: JsonValue };
  "instructions/setInstructionFiles": { params: InstructionsSetInstructionFilesParams; result: JsonValue };
  "instructions/getHarnessMeta": { params: InstructionsGetHarnessMetaParams; result: JsonValue };
  "instructions/saveHarnessMeta": { params: InstructionsSaveHarnessMetaParams; result: JsonValue };
  "instructions/resetHarnessCategory": { params: InstructionsResetHarnessCategoryParams; result: JsonValue };
  "instructions/saveModelRule": { params: InstructionsSaveModelRuleParams; result: JsonValue };
  "instructions/deleteModelRule": { params: InstructionsDeleteModelRuleParams; result: JsonValue };
  "instructions/saveSystemRule": { params: InstructionsSaveSystemRuleParams; result: JsonValue };
  "instructions/deleteSystemRule": { params: InstructionsDeleteSystemRuleParams; result: JsonValue };
  "instructions/previewHarness": { params: InstructionsPreviewHarnessParams; result: JsonValue };
  "instructions/previewModelRuleMatches": { params: InstructionsPreviewModelRuleMatchesParams; result: InstructionsPreviewModelRuleMatchesResult };
  "instructions/listHarnessTools": { params: InstructionsListHarnessToolsParams; result: JsonValue };
  "instructions/saveProjectInstruction": { params: InstructionsSaveProjectInstructionParams; result: JsonValue };
  "instructions/deleteProjectInstruction": { params: InstructionsDeleteProjectInstructionParams; result: JsonValue };
  "connector/listConnectorTools": { params: ConnectorListConnectorToolsParams; result: JsonValue };
  "connector/addConnectorAccount": { params: ConnectorAddConnectorAccountParams; result: JsonValue };
  "config/getAutoClear": { params: ConfigGetAutoClearParams; result: JsonValue };
  "config/getCacheWarmingSettings": { params: ConfigGetCacheWarmingSettingsParams; result: JsonValue };
  "config/getCompactionSettings": { params: ConfigGetCompactionSettingsParams; result: JsonValue };
  "config/getDeveloperSettings": { params: ConfigGetDeveloperSettingsParams; result: JsonValue };
  "config/getOutputStyle": { params: ConfigGetOutputStyleParams; result: JsonValue };
  "config/getOrchestrationMode": { params: ConfigGetOrchestrationModeParams; result: JsonValue };
  "config/getConfiguredOrchestrationMode": { params: ConfigGetConfiguredOrchestrationModeParams; result: JsonValue };
  "config/getProfile": { params: ConfigGetProfileParams; result: JsonValue };
  "config/getRecapSettings": { params: ConfigGetRecapSettingsParams; result: JsonValue };
  "config/getSessionTitleSettings": { params: ConfigGetSessionTitleSettingsParams; result: JsonValue };
  "config/getHeartbeatSettings": { params: ConfigGetHeartbeatSettingsParams; result: JsonValue };
  "config/getReactionSettings": { params: ConfigGetReactionSettingsParams; result: JsonValue };
  "config/getSystemShell": { params: ConfigGetSystemShellParams; result: JsonValue };
  "config/getTheme": { params: ConfigGetThemeParams; result: JsonValue };
  "config/getToolModuleSettings": { params: ConfigGetToolModuleSettingsParams; result: ToolModuleSettings };
  "config/getUpdateSettings": { params: ConfigGetUpdateSettingsParams; result: JsonValue };
  "config/getWorktreeSettings": { params: ConfigGetWorktreeSettingsParams; result: JsonValue };
  "config/listOutputStyles": { params: ConfigListOutputStylesParams; result: JsonValue };
  "config/getNetworkProxy": { params: ConfigGetNetworkProxyParams; result: JsonValue };
  "config/testNetworkProxy": { params: ConfigTestNetworkProxyParams; result: JsonValue };
  "config/getWorkflowPack": { params: ConfigGetWorkflowPackParams; result: JsonValue };
  "config/isSetupRequestActive": { params: ConfigIsSetupRequestActiveParams; result: JsonValue };
  "config/setAutoUpdate": { params: ConfigSetAutoUpdateParams; result: JsonValue };
  "config/setCacheWarmingEnabled": { params: ConfigSetCacheWarmingEnabledParams; result: JsonValue };
  "config/setRecapEnabled": { params: ConfigSetRecapEnabledParams; result: JsonValue };
  "config/setAiSessionTitles": { params: ConfigSetAiSessionTitlesParams; result: JsonValue };
  "config/setHeartbeatEnabled": { params: ConfigSetHeartbeatEnabledParams; result: JsonValue };
  "config/setReactionsEnabled": { params: ConfigSetReactionsEnabledParams; result: JsonValue };
  "config/setWebSearchEnabled": { params: ConfigSetWebSearchEnabledParams; result: JsonValue };
  "config/setMemoryToolsEnabled": { params: ConfigSetMemoryToolsEnabledParams; result: JsonValue };
  "config/setAutoClear": { params: ConfigSetAutoClearParams; result: JsonValue };
  "config/setCompactionSettings": { params: ConfigSetCompactionSettingsParams; result: JsonValue };
  "config/setDeveloperOption": { params: ConfigSetDeveloperOptionParams; result: JsonValue };
  "config/setProfile": { params: ConfigSetProfileParams; result: JsonValue };
  "config/setHeartbeatInterval": { params: ConfigSetHeartbeatIntervalParams; result: JsonValue };
  "config/setSystemShell": { params: ConfigSetSystemShellParams; result: JsonValue };
  "config/setTheme": { params: ConfigSetThemeParams; result: JsonValue };
  "config/setWebSearchRoute": { params: ConfigSetWebSearchRouteParams; result: JsonValue };
  "config/setAutoEffortBase": { params: ConfigSetAutoEffortBaseParams; result: JsonValue };
  "config/setAutoEffortJudge": { params: ConfigSetAutoEffortJudgeParams; result: JsonValue };
  "config/setBuiltinToolEnabled": { params: ConfigSetBuiltinToolEnabledParams; result: JsonValue };
  "config/installBuiltinFeature": { params: ConfigInstallBuiltinFeatureParams; result: JsonValue };
  "config/setWorktreeSettings": { params: ConfigSetWorktreeSettingsParams; result: JsonValue };
  "config/setNetworkProxy": { params: ConfigSetNetworkProxyParams; result: JsonValue };
  "config/saveWorkflowPack": { params: ConfigSaveWorkflowPackParams; result: JsonValue };
  "config/createWorkflow": { params: ConfigCreateWorkflowParams; result: JsonValue };
  "config/deleteWorkflow": { params: ConfigDeleteWorkflowParams; result: JsonValue };
  "config/setModelPreferences": { params: ConfigSetModelPreferencesParams; result: JsonValue };
  "config/skipOnboarding": { params: ConfigSkipOnboardingParams; result: JsonValue };
  "config/completeOnboarding": { params: ConfigCompleteOnboardingParams; result: JsonValue };
  "config/saveStarterGuideState": { params: ConfigSaveStarterGuideStateParams; result: JsonValue };
  "config/claimSetupRequest": { params: ConfigClaimSetupRequestParams; result: JsonValue };
  "config/completeSetupRequest": { params: ConfigCompleteSetupRequestParams; result: JsonValue };
  "config/setExtensionScope": { params: ConfigSetExtensionScopeParams; result: JsonValue };
  "config/read": { params: ConfigReadParams; result: ConfigReadResponse };
  "config/value/write": { params: ConfigValueWriteParams; result: ConfigWriteResponse };
  "config/batchWrite": { params: ConfigBatchWriteParams; result: ConfigWriteResponse };
  "channel/getChannelSettings": { params: ChannelGetChannelSettingsParams; result: JsonValue };
  "channel/getChannelSetup": { params: ChannelGetChannelSetupParams; result: JsonValue };
  "channel/getChannelWorkerStatus": { params: ChannelGetChannelWorkerStatusParams; result: JsonValue };
  "channel/setWebhookConfig": { params: ChannelSetWebhookConfigParams; result: JsonValue };
  "channel/saveSchedule": { params: ChannelSaveScheduleParams; result: JsonValue };
  "channel/deleteSchedule": { params: ChannelDeleteScheduleParams; result: JsonValue };
  "channel/setScheduleEnabled": { params: ChannelSetScheduleEnabledParams; result: JsonValue };
  "channel/runScheduleNow": { params: ChannelRunScheduleNowParams; result: JsonValue };
  "channel/runWebhookNow": { params: ChannelRunWebhookNowParams; result: JsonValue };
  "channel/retryRoutineDelivery": { params: ChannelRetryRoutineDeliveryParams; result: JsonValue };
  "channel/testWebhook": { params: ChannelTestWebhookParams; result: JsonValue };
  "channel/saveWebhook": { params: ChannelSaveWebhookParams; result: JsonValue };
  "channel/deleteWebhook": { params: ChannelDeleteWebhookParams; result: JsonValue };
  "channel/setWebhookEnabled": { params: ChannelSetWebhookEnabledParams; result: JsonValue };
  "import/getConversationImportJobs": { params: ImportGetConversationImportJobsParams; result: JsonValue };
  "import/listImportableConversations": { params: ImportListImportableConversationsParams; result: JsonValue };
  "import/startConversationImport": { params: ImportStartConversationImportParams; result: JsonValue };
  "import/cancelConversationImport": { params: ImportCancelConversationImportParams; result: JsonValue };
  "import/registerConversationImportFile": { params: ImportRegisterConversationImportFileParams; result: JsonValue };
  "media/getMediaDefault": { params: MediaGetMediaDefaultParams; result: JsonValue };
  "media/getMediaJob": { params: MediaGetMediaJobParams; result: JsonValue };
  "media/getMediaPins": { params: MediaGetMediaPinsParams; result: JsonValue };
  "media/listMediaAssets": { params: MediaListMediaAssetsParams; result: JsonValue };
  "media/listMediaBoards": { params: MediaListMediaBoardsParams; result: JsonValue };
  "media/listMediaLanes": { params: MediaListMediaLanesParams; result: JsonValue };
  "media/readMediaAsset": { params: MediaReadMediaAssetParams; result: JsonValue };
  "media/resolveMediaFile": { params: MediaResolveMediaFileParams; result: JsonValue };
  "media/startMediaJob": { params: MediaStartMediaJobParams; result: JsonValue };
  "media/cancelMediaJob": { params: MediaCancelMediaJobParams; result: JsonValue };
  "media/deleteMediaAsset": { params: MediaDeleteMediaAssetParams; result: JsonValue };
  "media/deleteMediaAssets": { params: MediaDeleteMediaAssetsParams; result: JsonValue };
  "media/createMediaBoard": { params: MediaCreateMediaBoardParams; result: JsonValue };
  "media/renameMediaBoard": { params: MediaRenameMediaBoardParams; result: JsonValue };
  "media/deleteMediaBoard": { params: MediaDeleteMediaBoardParams; result: JsonValue };
  "media/setMediaAssetBoard": { params: MediaSetMediaAssetBoardParams; result: JsonValue };
  "media/setMediaDefault": { params: MediaSetMediaDefaultParams; result: JsonValue };
  "media/setMediaPin": { params: MediaSetMediaPinParams; result: JsonValue };
  "media/cacheMediaThumbnail": { params: MediaCacheMediaThumbnailParams; result: JsonValue };
  "media/openMediaAsset": { params: MediaOpenMediaAssetParams; result: JsonValue };
  "media/openMediaFolder": { params: MediaOpenMediaFolderParams; result: JsonValue };
  "media/getMediaPrice": { params: MediaGetMediaPriceParams; result: JsonValue };
  "media/getDreaminaConnector": { params: MediaGetDreaminaConnectorParams; result: JsonValue };
  "media/setDreaminaConnector": { params: MediaSetDreaminaConnectorParams; result: JsonValue };
  "mcp/getMcpServerConfig": { params: McpGetMcpServerConfigParams; result: JsonValue };
  "mcp/getMcpOAuthLoginStatus": { params: McpGetMcpOAuthLoginStatusParams; result: JsonValue };
  "mcp/mcpStatus": { params: McpMcpStatusParams; result: JsonValue };
  "mcp/addMcpServer": { params: McpAddMcpServerParams; result: JsonValue };
  "mcp/saveMcpServer": { params: McpSaveMcpServerParams; result: JsonValue };
  "mcp/removeMcpServer": { params: McpRemoveMcpServerParams; result: JsonValue };
  "mcp/setMcpServerEnabled": { params: McpSetMcpServerEnabledParams; result: JsonValue };
  "mcp/reconnectMcp": { params: McpReconnectMcpParams; result: JsonValue };
  "mcp/beginMcpOAuthLogin": { params: McpBeginMcpOAuthLoginParams; result: JsonValue };
  "mcp/cancelMcpOAuthLogin": { params: McpCancelMcpOAuthLoginParams; result: JsonValue };
  "mcp/completeMcpOAuthLogin": { params: McpCompleteMcpOAuthLoginParams; result: JsonValue };
  "mcp/signOutMcpServer": { params: McpSignOutMcpServerParams; result: JsonValue };
  "mcp/probeMcpServerAuth": { params: McpProbeMcpServerAuthParams; result: JsonValue };
  "mcp/enablePluginMcp": { params: McpEnablePluginMcpParams; result: JsonValue };
  "account/getOAuthProviderLoginStatus": { params: AccountGetOAuthProviderLoginStatusParams; result: JsonValue };
  "account/listWebSearchModels": { params: AccountListWebSearchModelsParams; result: JsonValue };
  "account/getQuotaHistory": { params: AccountGetQuotaHistoryParams; result: JsonValue };
  "account/authenticateProvider": { params: AccountAuthenticateProviderParams; result: JsonValue };
  "account/beginOAuthProviderLogin": { params: AccountBeginOAuthProviderLoginParams; result: JsonValue };
  "account/completeOAuthProviderLogin": { params: AccountCompleteOAuthProviderLoginParams; result: JsonValue };
  "account/cancelOAuthProviderLogin": { params: AccountCancelOAuthProviderLoginParams; result: JsonValue };
  "account/loginOAuthProvider": { params: AccountLoginOAuthProviderParams; result: JsonValue };
  "account/forgetProviderAuth": { params: AccountForgetProviderAuthParams; result: JsonValue };
  "account/updateProviderAccounts": { params: AccountUpdateProviderAccountsParams; result: JsonValue };
  "account/saveProviderApiKey": { params: AccountSaveProviderApiKeyParams; result: JsonValue };
  "account/saveCustomProvider": { params: AccountSaveCustomProviderParams; result: JsonValue };
  "account/saveCustomProviderKey": { params: AccountSaveCustomProviderKeyParams; result: JsonValue };
  "account/removeCustomProvider": { params: AccountRemoveCustomProviderParams; result: JsonValue };
  "account/updateCustomProviderModel": { params: AccountUpdateCustomProviderModelParams; result: JsonValue };
  "account/testCustomProvider": { params: AccountTestCustomProviderParams; result: JsonValue };
  "account/checkCustomProviderKeyEnv": { params: AccountCheckCustomProviderKeyEnvParams; result: JsonValue };
  "account/discoverCustomProviderModels": { params: AccountDiscoverCustomProviderModelsParams; result: JsonValue };
  "account/saveOpenAIUsageSessionKey": { params: AccountSaveOpenAIUsageSessionKeyParams; result: JsonValue };
  "account/consumeCodexRateLimitResetCredit": { params: AccountConsumeCodexRateLimitResetCreditParams; result: JsonValue };
  "account/refreshProviderSetup": { params: AccountRefreshProviderSetupParams; result: EmptyResult };
  "localProvider/searchLocalProviderModels": { params: LocalProviderSearchLocalProviderModelsParams; result: JsonValue };
  "localProvider/inspectHuggingFaceModel": { params: LocalProviderInspectHuggingFaceModelParams; result: JsonValue };
  "localProvider/getLocalProviderModelDetails": { params: LocalProviderGetLocalProviderModelDetailsParams; result: JsonValue };
  "localProvider/installLocalProviderModel": { params: LocalProviderInstallLocalProviderModelParams; result: JsonValue };
  "localProvider/startLocalProviderInstallation": { params: LocalProviderStartLocalProviderInstallationParams; result: JsonValue };
  "localProvider/cancelLocalProviderInstallation": { params: LocalProviderCancelLocalProviderInstallationParams; result: JsonValue };
  "localProvider/discardLocalProviderInstallation": { params: LocalProviderDiscardLocalProviderInstallationParams; result: JsonValue };
  "localProvider/setLocalProviderIdleTtl": { params: LocalProviderSetLocalProviderIdleTtlParams; result: JsonValue };
  "localProvider/setLocalProviderContext": { params: LocalProviderSetLocalProviderContextParams; result: JsonValue };
  "localProvider/registerHuggingFaceModel": { params: LocalProviderRegisterHuggingFaceModelParams; result: JsonValue };
  "localProvider/startLocalProviderModelMaintenance": { params: LocalProviderStartLocalProviderModelMaintenanceParams; result: JsonValue };
  "localProvider/deleteLocalProviderModel": { params: LocalProviderDeleteLocalProviderModelParams; result: JsonValue };
  "localProvider/checkLocalProviderRuntimeUpdate": { params: LocalProviderCheckLocalProviderRuntimeUpdateParams; result: JsonValue };
  "localProvider/installLocalProviderRuntimeUpdate": { params: LocalProviderInstallLocalProviderRuntimeUpdateParams; result: JsonValue };
  "localProvider/revertLocalProviderRuntime": { params: LocalProviderRevertLocalProviderRuntimeParams; result: JsonValue };
  "usage/getUsageDashboard": { params: UsageGetUsageDashboardParams; result: JsonValue };
  "usage/getUsageStats": { params: UsageGetUsageStatsParams; result: JsonValue };
  "usage/getUsageRequests": { params: UsageGetUsageRequestsParams; result: JsonValue };
  "update/getUpdateStatus": { params: UpdateGetUpdateStatusParams; result: JsonValue };
  "update/checkForUpdate": { params: UpdateCheckForUpdateParams; result: JsonValue };
  "update/runUpdateNow": { params: UpdateRunUpdateNowParams; result: JsonValue };
  "update/desktop/command": { params: UpdateDesktopCommandParams; result: JsonValue };
  "voice/getVoiceStatus": { params: VoiceGetVoiceStatusParams; result: JsonValue };
  "voice/toggleVoice": { params: VoiceToggleVoiceParams; result: JsonValue };
  "voice/setVoiceVocabulary": { params: VoiceSetVoiceVocabularyParams; result: JsonValue };
  "voice/transcribeAudio": { params: VoiceTranscribeAudioParams; result: JsonValue };
  "voice/prepareTranscription": { params: VoicePrepareTranscriptionParams; result: JsonValue };
  "tidy/getTidyEngineStatus": { params: TidyGetTidyEngineStatusParams; result: JsonValue };
  "tidy/getTidyInstallStatus": { params: TidyGetTidyInstallStatusParams; result: JsonValue };
  "storage/getStorageSummary": { params: StorageGetStorageSummaryParams; result: StorageSummary };
  "storage/listStorageItems": { params: StorageListStorageItemsParams; result: StorageItems };
  "storage/previewStorageClean": { params: StoragePreviewStorageCleanParams; result: StorageCleanPreview };
  "storage/cleanStorage": { params: StorageCleanStorageParams; result: StorageCleanStarted };
  "storage/cancelStorageClean": { params: StorageCancelStorageCleanParams; result: StorageCleanCancelled };
  "stats/getSharedStats": { params: StatsGetSharedStatsParams; result: SharedStats };
  "stats/getCreditedPeople": { params: StatsGetCreditedPeopleParams; result: CreditedPeople };
  "stats/lookIn": { params: StatsLookInParams; result: JsonValue };
  "stats/previewStatsReport": { params: StatsPreviewStatsReportParams; result: StatsReportPreview };
  "stats/setStatsSharing": { params: StatsSetStatsSharingParams; result: StatsSharing };
  "skills/skillsStatus": { params: SkillsSkillsStatusParams; result: JsonValue };
  "skills/skillContent": { params: SkillsSkillContentParams; result: JsonValue };
  "skills/getDisabledSkills": { params: SkillsGetDisabledSkillsParams; result: JsonValue };
  "skills/addSkill": { params: SkillsAddSkillParams; result: JsonValue };
  "skills/saveSkill": { params: SkillsSaveSkillParams; result: JsonValue };
  "skills/removeSkill": { params: SkillsRemoveSkillParams; result: JsonValue };
  "skills/reloadSkills": { params: SkillsReloadSkillsParams; result: JsonValue };
  "skills/setDisabledSkills": { params: SkillsSetDisabledSkillsParams; result: JsonValue };
  "skills/setSkillEnabled": { params: SkillsSetSkillEnabledParams; result: JsonValue };
  "plugins/pluginsStatus": { params: PluginsPluginsStatusParams; result: JsonValue };
  "plugins/addPlugin": { params: PluginsAddPluginParams; result: JsonValue };
  "plugins/updatePlugin": { params: PluginsUpdatePluginParams; result: JsonValue };
  "plugins/setPluginEnabled": { params: PluginsSetPluginEnabledParams; result: JsonValue };
  "plugins/removePlugin": { params: PluginsRemovePluginParams; result: JsonValue };
  "plugins/reloadPlugins": { params: PluginsReloadPluginsParams; result: JsonValue };
  "tools/toolsStatus": { params: ToolsToolsStatusParams; result: JsonValue };
  "memory/memoryControl": { params: MemoryMemoryControlParams; result: JsonValue };
  "memory/recall": { params: MemoryRecallParams; result: JsonValue };
  "diagnostics/runDoctor": { params: DiagnosticsRunDoctorParams; result: JsonValue };
  "diagnostics/repairDoctor": { params: DiagnosticsRepairDoctorParams; result: JsonValue };
  "project/list": { params: ProjectListParams; result: JsonValue };
  "project/read": { params: ProjectReadParams; result: JsonValue };
  "project/create": { params: ProjectCreateParams; result: JsonValue };
  "project/touch": { params: ProjectTouchParams; result: JsonValue };
  "project/update": { params: ProjectUpdateParams; result: JsonValue };
  "project/delete": { params: ProjectDeleteParams; result: JsonValue };
  "project/ensureDirectory": { params: ProjectEnsureDirectoryParams; result: JsonValue };
  "project/directory": { params: ProjectDirectoryParams; result: JsonValue };
  "project/recoveryDirectory": { params: ProjectRecoveryDirectoryParams; result: JsonValue };
  "project/taskWorkspace": { params: ProjectTaskWorkspaceParams; result: JsonValue };
  "project/codeGraph": { params: ProjectCodeGraphParams; result: JsonValue };
  "projectFs/listDir": { params: ProjectFsListDirParams; result: JsonValue };
  "projectFs/readText": { params: ProjectFsReadTextParams; result: JsonValue };
  "projectFs/writeText": { params: ProjectFsWriteTextParams; result: JsonValue };
  "projectFs/writeTextBatch": { params: ProjectFsWriteTextBatchParams; result: JsonValue };
  "projectFs/stat": { params: ProjectFsStatParams; result: JsonValue };
  "projectFs/create": { params: ProjectFsCreateParams; result: JsonValue };
  "projectFs/rename": { params: ProjectFsRenameParams; result: JsonValue };
  "projectFs/move": { params: ProjectFsMoveParams; result: JsonValue };
  "projectFs/copy": { params: ProjectFsCopyParams; result: JsonValue };
  "projectFs/trash": { params: ProjectFsTrashParams; result: JsonValue };
  "projectFs/entryPath": { params: ProjectFsEntryPathParams; result: JsonValue };
  "projectFs/readLocal": { params: ProjectFsReadLocalParams; result: JsonValue };
  "projectFs/statLocal": { params: ProjectFsStatLocalParams; result: JsonValue };
  "projectFs/browseDirs": { params: ProjectFsBrowseDirsParams; result: JsonValue };
  "projectFs/searchText": { params: ProjectFsSearchTextParams; result: JsonValue };
  "projectFs/replaceText": { params: ProjectFsReplaceTextParams; result: JsonValue };
  "projectFs/recovery": { params: ProjectFsRecoveryParams; result: JsonValue };
  "projectFs/backup/read": { params: ProjectFsBackupReadParams; result: JsonValue };
  "projectFs/backup/write": { params: ProjectFsBackupWriteParams; result: JsonValue };
  "projectFs/backup/delete": { params: ProjectFsBackupDeleteParams; result: JsonValue };
  "projectFs/workspaceFile/read": { params: ProjectFsWorkspaceFileReadParams; result: JsonValue };
  "projectFs/workspaceFile/write": { params: ProjectFsWorkspaceFileWriteParams; result: JsonValue };
  "projectFs/readEditorSettings": { params: ProjectFsReadEditorSettingsParams; result: JsonValue };
  "projectFs/captureSnapshot": { params: ProjectFsCaptureSnapshotParams; result: JsonValue };
  "projectFs/localPageUrl": { params: ProjectFsLocalPageUrlParams; result: JsonValue };
  "projectFs/localPage/virtual": { params: ProjectFsLocalPageVirtualParams; result: JsonValue };
  "projectFs/grant/describe": { params: ProjectFsGrantDescribeParams; result: JsonValue };
  "projectFs/grant/redeem": { params: ProjectFsGrantRedeemParams; result: JsonValue };
  "projectFs/localPage/revokeOwner": { params: ProjectFsLocalPageRevokeOwnerParams; result: JsonValue };
  "projectFs/localPage/origin": { params: ProjectFsLocalPageOriginParams; result: JsonValue };
  "projectFs/localPage/assetType": { params: ProjectFsLocalPageAssetTypeParams; result: JsonValue };
  "projectFs/previewFile": { params: ProjectFsPreviewFileParams; result: JsonValue };
  "projectFs/previewRange": { params: ProjectFsPreviewRangeParams; result: JsonValue };
  "fs/watch": { params: FsWatchParams; result: Subscription };
  "fs/unwatch": { params: FsUnwatchParams; result: EmptyResult };
  "search/start": { params: SearchStartParams; result: Subscription };
  "search/update": { params: SearchUpdateParams; result: EmptyResult };
  "search/stop": { params: SearchStopParams; result: EmptyResult };
  "transfer/beginRead": { params: TransferBeginReadParams; result: TransferBeginReadResponse };
  "transfer/beginZip": { params: TransferBeginZipParams; result: TransferBeginReadResponse };
  "transfer/serverDownload/begin": { params: TransferServerDownloadBeginParams; result: TransferServerDownloadBeginResponse };
  "transfer/serverDownload/step": { params: TransferServerDownloadIdParams; result: TransferServerDownloadStepResponse };
  "transfer/serverDownload/finish": { params: TransferServerDownloadIdParams; result: TransferServerDownloadFinishResponse };
  "transfer/serverDownload/abort": { params: TransferServerDownloadIdParams; result: JsonValue };
  "transfer/serverDownload/check": { params: TransferServerDownloadCheckParams; result: JsonValue };
  "transfer/readRange": { params: TransferReadRangeParams; result: BlobReadResponse };
  "transfer/authorizeRead": { params: TransferAuthorizeReadParams; result: JsonValue };
  "transfer/redeemGrant": { params: TransferRedeemGrantParams; result: JsonValue };
  "transfer/finishRead": { params: TransferFinishReadParams; result: JsonValue };
  "transfer/endRead": { params: TransferEndReadParams; result: EmptyResult };
  "transfer/beginWrite": { params: TransferBeginWriteParams; result: JsonValue };
  "transfer/writeChunk": { params: TransferWriteChunkParams; result: EmptyResult };
  "transfer/commit": { params: TransferCommitParams; result: JsonValue };
  "transfer/abort": { params: TransferAbortParams; result: JsonValue };
  "transfer/trash/info": { params: TransferTrashInfoParams; result: JsonValue };
  "transfer/trash/entry": { params: TransferTrashEntryParams; result: JsonValue };
  "transfer/grant/mint": { params: TransferGrantMintParams; result: JsonValue };
  "lsp/subscribe": { params: LspSubscribeParams; result: Subscription };
  "lsp/unsubscribe": { params: LspSubscribeParams; result: EmptyResult };
  "lsp/document": { params: LspDocumentParams; result: JsonValue };
  "lsp/request": { params: LspRequestParams; result: JsonValue };
  "document/preview": { params: DocumentPreviewParams; result: JsonValue };
  "document/previewPages": { params: DocumentPreviewPagesParams; result: JsonValue };
  "document/libreOfficeStatus": { params: DocumentLibreOfficeStatusParams; result: JsonValue };
  "document/installLibreOffice": { params: DocumentInstallLibreOfficeParams; result: JsonValue };
  "git/status": { params: GitStatusParams; result: JsonValue };
  "git/branches": { params: GitBranchesParams; result: JsonValue };
  "git/log": { params: GitLogParams; result: JsonValue };
  "git/show": { params: GitShowParams; result: JsonValue };
  "git/showDiff": { params: GitShowDiffParams; result: JsonValue };
  "git/showFile": { params: GitShowFileParams; result: JsonValue };
  "git/diff": { params: GitDiffParams; result: JsonValue };
  "git/stashList": { params: GitStashListParams; result: JsonValue };
  "git/requestContext": { params: GitRequestContextParams; result: JsonValue };
  "git/cliStatus": { params: GitCliStatusParams; result: JsonValue };
  "git/globalConfig/read": { params: GitGlobalConfigReadParams; result: JsonValue };
  "git/watch": { params: GitWatchParams; result: Subscription };
  "git/unwatch": { params: GitUnwatchParams; result: EmptyResult };
  "git/stage": { params: GitStageParams; result: JsonValue };
  "git/unstage": { params: GitUnstageParams; result: JsonValue };
  "git/commit": { params: GitCommitParams; result: JsonValue };
  "git/commitPaths": { params: GitCommitPathsParams; result: JsonValue };
  "git/amend": { params: GitAmendParams; result: JsonValue };
  "git/undoLastCommit": { params: GitUndoLastCommitParams; result: JsonValue };
  "git/push": { params: GitPushParams; result: JsonValue };
  "git/pull": { params: GitPullParams; result: JsonValue };
  "git/fetch": { params: GitFetchParams; result: JsonValue };
  "git/sync": { params: GitSyncParams; result: JsonValue };
  "git/stash": { params: GitStashParams; result: JsonValue };
  "git/stashPop": { params: GitStashPopParams; result: JsonValue };
  "git/stashApply": { params: GitStashApplyParams; result: JsonValue };
  "git/stashDrop": { params: GitStashDropParams; result: JsonValue };
  "git/createTag": { params: GitCreateTagParams; result: JsonValue };
  "git/deleteTag": { params: GitDeleteTagParams; result: JsonValue };
  "git/deleteBranch": { params: GitDeleteBranchParams; result: JsonValue };
  "git/renameBranch": { params: GitRenameBranchParams; result: JsonValue };
  "git/resetToCommit": { params: GitResetToCommitParams; result: JsonValue };
  "git/revertCommit": { params: GitRevertCommitParams; result: JsonValue };
  "git/revertFile": { params: GitRevertFileParams; result: JsonValue };
  "git/cherryPickCommit": { params: GitCherryPickCommitParams; result: JsonValue };
  "git/applyPatch": { params: GitApplyPatchParams; result: JsonValue };
  "git/ignore": { params: GitIgnoreParams; result: JsonValue };
  "git/continue": { params: GitContinueParams; result: JsonValue };
  "git/abortOperation": { params: GitAbortOperationParams; result: JsonValue };
  "git/globalConfig/write": { params: GitGlobalConfigWriteParams; result: JsonValue };
  "git/cli/install": { params: GitCliInstallParams; result: JsonValue };
  "github/status": { params: GithubStatusParams; result: JsonValue };
  "github/account": { params: GithubAccountParams; result: JsonValue };
  "github/login/start": { params: GithubLoginStartParams; result: JsonValue };
  "github/login/status": { params: GithubLoginStatusParams; result: JsonValue };
  "github/login/openBrowser": { params: GithubLoginOpenBrowserParams; result: JsonValue };
  "github/login/cancel": { params: GithubLoginCancelParams; result: JsonValue };
  "github/logout": { params: GithubLogoutParams; result: JsonValue };
  "github/install": { params: GithubInstallParams; result: JsonValue };
  "github/request": { params: GithubRequestParams; result: JsonValue };
  "github/starStatus": { params: GithubStarStatusParams; result: JsonValue };
  "github/star": { params: GithubStarParams; result: JsonValue };
  "github/pr/list": { params: GithubPrListParams; result: JsonValue };
  "github/pr/view": { params: GithubPrViewParams; result: JsonValue };
  "github/pr/diff": { params: GithubPrDiffParams; result: JsonValue };
  "github/pr/defaultBranch": { params: GithubPrDefaultBranchParams; result: JsonValue };
  "github/pr/create": { params: GithubPrCreateParams; result: JsonValue };
  "github/pr/checkout": { params: GithubPrCheckoutParams; result: JsonValue };
  "github/pr/merge": { params: GithubPrMergeParams; result: JsonValue };
  "review/diff/get": { params: ReviewDiffGetParams; result: JsonValue };
  "process/spawn": { params: ProcessSpawnParams; result: Subscription };
  "process/kill": { params: ProcessKillParams; result: EmptyResult };
  "process/resizePty": { params: ProcessResizePtyParams; result: EmptyResult };
  "process/writeStdin": { params: ProcessWriteStdinParams; result: EmptyResult };
  "terminal/ensure": { params: TerminalEnsureParams; result: JsonValue };
  "terminal/attach": { params: TerminalAttachParams; result: JsonValue };
  "terminal/profiles": { params: TerminalProfilesParams; result: JsonValue };
  "terminal/focus": { params: TerminalFocusParams; result: EmptyResult };
  "terminal/pause": { params: TerminalPauseParams; result: EmptyResult };
  "terminal/resume": { params: TerminalResumeParams; result: EmptyResult };
  "terminal/dispose": { params: TerminalDisposeParams; result: EmptyResult };
  "system/ports/subscribe": { params: SystemPortsSubscribeParams; result: Subscription };
  "system/ports/unsubscribe": { params: SystemPortsUnsubscribeParams; result: EmptyResult };
  "connections/subscribe": { params: ConnectionsSubscribeParams; result: Subscription };
  "connections/unsubscribe": { params: ConnectionsUnsubscribeParams; result: EmptyResult };
  "connections/ssh/list": { params: ConnectionsNoParams; result: Array<SshHost> };
  "connections/ssh/rename": { params: ConnectionsRenameParams; result: EmptyResult };
  "connections/ssh/forget": { params: ConnectionsIdParams; result: SshForgetResult };
  "connections/ssh/open": { params: ConnectionsIdParams; result: SshConnectResult };
  "connections/ssh/configHosts": { params: ConnectionsNoParams; result: Array<SshConfigHost> };
  "connections/ssh/inspect": { params: SshInspectParams; result: SshInspection };
  "connections/ssh/connect": { params: SshConnectParams; result: SshConnectResult };
  "connections/ssh/cancel": { params: SshCancelParams; result: EmptyResult };
  "connections/ssh/askpassReply": { params: SshAskpassReplyParams; result: EmptyResult };
  "connections/ssh/cleanup": { params: SshCleanupParams; result: SshCleanupResult };
  "connections/ssh/updateSettings": { params: SshUpdateSettingsParams; result: SshHost };
  "connections/ssh/diagnosticsLog": { params: SshDiagnosticsRefParams; result: SshLogView };
  "connections/ssh/diagnosticsCopy": { params: SshDiagnosticsRefParams; result: SshDiagnosticsText };
  "connections/ssh/serverLog": { params: SshDiagnosticsRefParams; result: SshServerLog };
  "connections/ssh/serverLogins": { params: ConnectionsIdParams; result: SshServerLogins };
  "connections/ssh/serverLoginBegin": { params: SshServerLoginProviderParams; result: SshServerLoginFlow };
  "connections/ssh/serverLoginStatus": { params: SshServerLoginFlowParams; result: SshServerLoginFlow };
  "connections/ssh/serverLoginComplete": { params: SshServerLoginCompleteParams; result: SshServerLoginFlow };
  "connections/ssh/serverLoginCancel": { params: SshServerLoginFlowParams; result: EmptyResult };
  "connections/ssh/serverLoginSaveKey": { params: SshServerLoginSaveKeyParams; result: SshServerLogins };
  "connections/ssh/serverLoginLogout": { params: SshServerLoginProviderParams; result: SshServerLogins };
  "connections/ssh/serverLoginRemoveCustom": { params: SshServerLoginProviderParams; result: SshServerLogins };
  "connections/ssh/openEphemeral": { params: SshOpenEphemeralParams; result: SshConnectResult };
  "connections/link/get": { params: ConnectionIdParams; result: ConnectionLinkView | null };
  "connections/link/retry": { params: ConnectionIdParams; result: EmptyResult };
  "connections/link/retryNow": { params: ConnectionIdParams; result: EmptyResult };
  "connections/link/requestSignIn": { params: ConnectionIdParams; result: EmptyResult };
  "connections/ports/list": { params: ConnectionIdParams; result: ServerPortsView };
  "connections/ports/forward": { params: PortsForwardParams; result: PortForward };
  "connections/ports/stop": { params: PortsStopParams; result: EmptyResult };
  "connections/ports/dismiss": { params: PortsDismissParams; result: EmptyResult };
  "connections/restore/get": { params: ConnectionsNoParams; result: ConnectionsRestoreState };
  "connections/restore/set": { params: ConnectionsRestoreState; result: EmptyResult };
  "connections/restore/progress": { params: ConnectionsNoParams; result: Array<ServerRestoreProgress> };
  "connections/endpoint": { params: ConnectionIdParams; result: ConnectionEndpoint };
  "remoteHosts/list": { params: ConnectionsNoParams; result: Array<RemoteHost> };
  "remoteHosts/redeemCode": { params: RemoteHostRedeemParams; result: RemoteHostRedeemed };
  "remoteHosts/rename": { params: ConnectionsRenameParams; result: RemoteHost };
  "remoteHosts/forget": { params: ConnectionsIdParams; result: EmptyResult };
  "remoteHosts/touch": { params: ConnectionsIdParams; result: EmptyResult };
  "remoteHosts/presence": { params: RemoteHostPresenceParams; result: RemoteHostPresenceResult };
  "remoteAccess/setEnabled": { params: RemoteAccessSetEnabledParams; result: JsonValue };
  "remoteAccess/setName": { params: RemoteAccessSetNameParams; result: JsonValue };
  "remoteAccess/setClientAlias": { params: RemoteAccessSetClientAliasParams; result: JsonValue };
  "remoteAccess/rotate": { params: RemoteAccessRotateParams; result: JsonValue };
  "remoteAccess/resolveClaim": { params: RemoteAccessResolveClaimParams; result: JsonValue };
  "remoteAccess/pairCode": { params: RemoteAccessPairCodeParams; result: JsonValue };
  "remoteAccess/revokeClient": { params: RemoteAccessRevokeClientParams; result: JsonValue };
  "remoteAccess/settleOwedControllerKeys": { params: RemoteAccessSettleOwedControllerKeysParams; result: JsonValue };
  "remoteAccess/deliverScreenControllerKey": { params: RemoteAccessDeliverScreenControllerKeyParams; result: JsonValue };
  "remoteAccess/pushPublicKey": { params: RemoteAccessPushPublicKeyParams; result: JsonValue };
  "remoteAccess/registerPushSubscription": { params: RemoteAccessRegisterPushSubscriptionParams; result: JsonValue };
  "remoteAccess/removePushSubscription": { params: RemoteAccessRemovePushSubscriptionParams; result: JsonValue };
  "remoteAccess/registerNativePush": { params: RemoteAccessRegisterNativePushParams; result: JsonValue };
  "remoteAccess/removeNativePush": { params: RemoteAccessRemoveNativePushParams; result: JsonValue };
  "remoteAccess/activate": { params: RemoteAccessActivateParams; result: JsonValue };
  "remoteAccess/state": { params: RemoteAccessStateParams; result: JsonValue };
  "pcAccess/readiness": { params: PcAccessReadinessParams; result: PcAccessReadiness };
  "pcAccess/approve": { params: PcAccessApproveParams; result: PcAccessApproval };
  "migrate/profile/status": { params: MigrateProfileStatusParams; result: MigrateProfileStatus };
  "migrate/profile/adopt": { params: MigrateProfileAdoptParams; result: MigrateProfileAdopted };
  "desktop/link/resolve": { params: DesktopLinkResolveParams; result: JsonValue };
  "desktop/link/resolvePath": { params: DesktopLinkResolvePathParams; result: JsonValue };
  "desktop/attachment/resolve": { params: DesktopAttachmentParams; result: JsonValue };
  "desktop/attachment/stage": { params: DesktopAttachmentParams; result: JsonValue };
  "desktop/workflowConfig/read": { params: DesktopWorkflowConfigReadParams; result: JsonValue };
  "desktop/fonts/list": { params: DesktopFontsListParams; result: JsonValue };
  "desktop/localLink/open": { params: DesktopLocalLinkOpenParams; result: JsonValue };
  "desktop/attachment/write": { params: DesktopAttachmentWriteParams; result: JsonValue };
  "desktop/attachment/thumbnail": { params: DesktopAttachmentThumbnailParams; result: JsonValue };
  "desktop/launchVersion/record": { params: DesktopLaunchVersionRecordParams; result: JsonValue };
  "desktop/launchVersion/acknowledge": { params: DesktopLaunchVersionAcknowledgeParams; result: JsonValue };
  "desktop/modelBootstrap/read": { params: DesktopModelBootstrapReadParams; result: JsonValue };
  "desktop/nativeToolCache/gc": { params: DesktopNativeToolCacheGcParams; result: JsonValue };
  "desktop/userFile/write": { params: DesktopUserFileWriteParams; result: JsonValue };
  "desktop/computer/inputAccess/request": { params: DesktopComputerInputAccessRequestParams; result: JsonValue };
  "desktopPet/state/read": { params: DesktopPetStateReadParams; result: DesktopPetPrefs };
  "desktopPet/state/write": { params: DesktopPetStateWriteParams; result: DesktopPetPrefs };
  "desktopPet/placement/resolve": { params: DesktopPetPlacementResolveParams; result: JsonValue };
  "browser/command": { params: BrowserCommandParams; result: JsonValue };
  "visualize/command": { params: VisualizeCommandParams; result: JsonValue };
  "computer/userControl": { params: ComputerUserControlParams; result: ComputerUserControlResult };
  "computer/bridge/run": { params: ComputerBridgeRunParams; result: ComputerBridgeRunResult };
  "computer/bridge/abort": { params: ComputerBridgeAbortParams; result: ComputerBridgeAbortResult };
  "browser/bridge/run": { params: BrowserBridgeRunParams; result: BrowserBridgeRunResult };
  "browser/bridge/turn": { params: BrowserBridgeTurnParams; result: BrowserBridgeRunResult };
  "browser/bridge/abort": { params: BrowserBridgeAbortParams; result: BrowserBridgeAbortResult };
  "dev/computer/run": { params: DevComputerRunParams; result: DevComputerRunResult };
  "notify/test": { params: NotifyTestParams; result: JsonValue };
  "notify/state": { params: NotifyStateParams; result: NotifyStateResult };
  "ui/settings/announce": { params: UiSettingsChangedParams; result: EmptyResult };
  "ui/providerModels/announce": { params: UiProviderModelsChangedParams; result: EmptyResult };
  "host/claim": { params: HostClaimParams; result: EmptyResult };
  "host/state/set": { params: HostStateSetParams; result: EmptyResult };
  "host/remoteTarget/set": { params: HostRemoteTargetSetParams; result: EmptyResult };
  "host/humanOnly/begin": { params: HostHumanOnlyBeginParams; result: HostHumanOnlyBeginResult };
  "host/humanOnly/end": { params: HostHumanOnlyEndParams; result: EmptyResult };
  "takeover/ready": { params: TakeoverReadyParams; result: TakeoverReadyResult };
  "takeover/state": { params: TakeoverStateParams; result: TakeoverStateResult };
  "test/browserEngine/run": { params: BrowserEngineTestRunParams; result: BrowserEngineTestRunResult };
  "browser/webrtcSignal": { params: BrowserWebrtcSignalParams; result: EmptyResult };
  "browser/stream": { params: BrowserStreamParams; result: EmptyResult };
  "browser/screenDisplays": { params: ScreenDisplaysParams; result: JsonValue };
  "modelProxy/run": { params: ModelProxyRunParams; result: ModelProxyResult };
};

export type ClientMethod = keyof ClientMethods;

/** Params and result of every server request (core → client). */
export type ServerRequestMethods = {
  "item/tool/requestApproval": { params: ToolApprovalRequestParams; result: ToolApprovalDecision };
  "item/tool/requestUserInput": { params: UserInputRequestParams; result: ToolApprovalDecision };
  "item/permissions/requestApproval": { params: PermissionsRequestParams; result: ToolApprovalDecision };
  "item/browser/requestApproval": { params: BrowserApprovalRequestParams; result: ToolApprovalDecision };
  "item/computer/requestApproval": { params: ComputerApprovalRequestParams; result: ToolApprovalDecision };
  "host/browser/command": { params: HostCommandParams; result: JsonValue };
  "host/browser/liveControl": { params: HostBrowserLiveControlParams; result: JsonValue };
  "host/browser/pages/resolve": { params: HostBrowserPagesResolveParams; result: HostBrowserPagesResolveResult };
  "host/browser/pages/list": { params: HostBrowserPagesListParams; result: HostBrowserPagesListResult };
  "host/browser/pages/close": { params: HostBrowserPagesCloseParams; result: HostBrowserPagesCloseResult };
  "host/browser/pages/surface": { params: HostBrowserPagesSurfaceParams; result: HostBrowserPagesSurfaceResult };
  "host/browser/page/navigate": { params: HostBrowserPageNavigateParams; result: HostBrowserPageNavigateResult };
  "host/browser/page/stop": { params: HostBrowserPageStopParams; result: HostBrowserPageFactsResult };
  "host/browser/page/eval": { params: HostBrowserPageEvalParams; result: HostBrowserPageEvalResult };
  "host/browser/page/read": { params: HostBrowserPageReadParams; result: HostBrowserPageReadResult };
  "host/browser/page/renderCheckpoint": { params: HostBrowserPageRenderCheckpointParams; result: HostBrowserPageRenderCheckpointResult };
  "host/browser/page/domQuiet": { params: HostBrowserPageDomQuietParams; result: HostBrowserPageDomQuietResult };
  "host/browser/page/dialog/answer": { params: HostBrowserPageDialogAnswerParams; result: HostBrowserPageDialogAnswerResult };
  "host/browser/page/sync": { params: HostBrowserPageSyncParams; result: HostBrowserPageSyncResult };
  "host/browser/snapshot": { params: HostBrowserSnapshotParams; result: HostBrowserSnapshotResult };
  "host/browser/revision": { params: HostBrowserRevisionParams; result: HostBrowserRevisionResult };
  "host/browser/ref/call": { params: HostBrowserRefCallParams; result: HostBrowserRefCallResult };
  "host/browser/ref/mint": { params: HostBrowserRefMintParams; result: HostBrowserRefMintResult };
  "host/browser/input/batch": { params: HostBrowserInputBatchParams; result: HostBrowserInputBatchResult };
  "host/browser/screenshot": { params: HostBrowserScreenshotParams; result: HostBrowserScreenshotResult };
  "host/browser/cdp/send": { params: HostBrowserCdpSendParams; result: HostBrowserCdpSendResult };
  "host/browser/cookies": { params: HostBrowserCookiesParams; result: HostBrowserCookiesResult };
  "host/browser/storage": { params: HostBrowserStorageParams; result: HostBrowserStorageResult };
  "host/browser/initScripts": { params: HostBrowserInitScriptsParams; result: HostBrowserInitScriptsResult };
  "host/browser/intercept": { params: HostBrowserInterceptParams; result: HostBrowserInterceptResult };
  "host/browser/performance": { params: HostBrowserPerformanceParams; result: HostBrowserPerformanceResult };
  "host/browser/emulation": { params: HostBrowserEmulationParams; result: HostBrowserEmulationResult };
  "host/browser/downloads": { params: HostBrowserDownloadsParams; result: HostBrowserDownloadsResult };
  "host/browser/upload": { params: HostBrowserUploadParams; result: HostBrowserUploadResult };
  "host/browser/upload/receiver": { params: HostBrowserUploadReceiverParams; result: HostBrowserUploadReceiverResult };
  "host/browser/signIn": { params: HostBrowserSignInParams; result: HostBrowserSignInResult };
  "host/browser/credentials/fill": { params: HostBrowserCredentialsFillParams; result: HostBrowserCredentialsFillResult };
  "host/browser/turn": { params: HostBrowserTurnParams; result: HostBrowserTurnResult };
  "host/screen/indicator": { params: ScreenIndicatorParams; result: ScreenIndicatorResult };
  "host/computer/capture": { params: HostComputerCaptureParams; result: HostComputerCaptureResult };
  "host/computer/displays": { params: HostComputerDisplaysParams; result: Array<HostComputerDisplay> };
  "host/computer/foregroundLease": { params: HostComputerForegroundLeaseParams; result: HostComputerForegroundLeaseResult };
  "host/computer/internalWindows": { params: HostComputerInternalWindowsParams; result: HostComputerInternalWindowsResult };
  "host/computer/pointerFeedback": { params: HostComputerPointerFeedbackParams; result: null };
  "host/computer/pixels": { params: HostComputerPixelsParams; result: HostComputerPixelsResult };
  "host/computer/appWindows": { params: HostComputerAppWindowsParams; result: HostComputerAppWindowsResult };
  "host/computer/appInput": { params: HostComputerAppInputParams; result: HostComputerAppInputResult };
  "host/computer/cursorPrepare": { params: HostComputerCursorPrepareParams; result: HostComputerCursorPrepareResult };
  "host/computer/permissions": { params: HostComputerPermissionsParams; result: HostComputerPermissionsResult };
  "host/computer/processFate": { params: HostComputerProcessFateParams; result: HostComputerProcessFateResult };
  "host/computer/revokeScopes": { params: HostComputerRevokeScopesParams; result: HostComputerRevokeScopesResult };
  "host/computer/command": { params: HostComputerCommandParams; result: HostComputerCommandResult };
  "host/visualize/command": { params: HostVisualizeCommandParams; result: JsonValue | null };
  "host/systemProxy/resolve": { params: HostSystemProxyResolveParams; result: HostSystemProxyResolveResponse };
  "host/notification/status": { params: HostNotificationStatusParams; result: HostNotificationStatus };
  "host/update/command": { params: HostUpdateCommandParams; result: JsonValue };
  "host/capture/fileSnapshot": { params: HostFileSnapshotParams; result: HostFileSnapshot };
  "host/files/trashItem": { params: HostFilesTrashItemParams; result: JsonValue };
  "host/window/open": { params: HostWindowOpenParams; result: HostWindowOpenResult };
  "host/window/close": { params: HostWindowCloseParams; result: EmptyResult };
  "host/window/focus": { params: HostWindowFocusParams; result: EmptyResult };
  "model/proxy/execute": { params: ModelProxyExecuteParams; result: ModelProxyResult };
};

/** Params of every server notification. */
export type ServerNotificationMethods = {
  "thread/snapshot": ThreadSnapshotParams;
  "thread/closed": ThreadIdParams;
  "thread/status/changed": ThreadStatusChangedParams;
  "thread/stage/updated": ThreadStageUpdatedParams;
  "thread/name/updated": ThreadNameUpdatedParams;
  "thread/tokenUsage/updated": TokenUsageUpdatedParams;
  "thread/goal/updated": ThreadValueParams;
  "thread/goal/cleared": ThreadIdParams;
  "thread/queue/changed": ThreadQueueChangedParams;
  "turn/started": TurnNotificationParams;
  "turn/completed": TurnNotificationParams;
  "thread/notification": ThreadNotificationParams;
  "thread/modelRequest/updated": ModelRequestUpdatedParams;
  "thread/toolBatch/updated": ToolBatchUpdatedParams;
  "item/started": ItemNotificationParams;
  "item/completed": ItemNotificationParams;
  "item/agentMessage/delta": ItemDeltaParams;
  "item/reasoning/textDelta": ItemDeltaParams;
  "item/reasoning/summaryTextDelta": ItemDeltaParams;
  "thread/historyReset": ThreadHistoryResetParams;
  "thread/transcript/changed": ThreadTranscriptChangedParams;
  "thread/window/changed": ThreadWindowChangedParams;
  "thread/frame": ThreadFrameParams;
  "thread/runtime/updated": ThreadSectionParams<ThreadRuntime>;
  "thread/route/updated": ThreadSectionParams<ThreadRoute>;
  "thread/context/updated": ThreadSectionParams<ThreadContext>;
  "thread/todo/updated": ThreadSectionParams<JsonValue | null>;
  "thread/quotaResume/updated": ThreadSectionParams<QuotaResume | null>;
  "thread/agents/updated": ThreadSectionParams<ThreadAgents>;
  "thread/shellJobs/updated": ThreadSectionParams<JsonValue>;
  "thread/workflow/updated": ThreadSectionParams<ThreadWorkflow>;
  "thread/workspace/updated": ThreadSectionParams<JsonValue | null>;
  "thread/approvals/updated": ThreadSectionParams<ThreadApprovals>;
  "thread/promptRestore": ThreadSectionParams<PromptRestore | null>;
  "thread/pendingUndo/updated": ThreadSectionParams<PendingUndoState | null>;
  "thread/undoScope/updated": ThreadSectionParams<string>;
  "thread/damage/updated": ThreadSectionParams<ThreadDamage | null>;
  "thread/providerAccount/changed": ThreadSectionParams<ProviderAccountChange | null>;
  "thread/promptHistory/updated": ThreadSectionParams<PromptHistoryChange>;
  "thread/remote/updated": ThreadSectionParams<boolean>;
  "thread/setupUiRequest/updated": ThreadSectionParams<SetupUiRequest | null>;
  "thread/roomView/updated": ThreadSectionParams<ThreadRoomView | null>;
  "error": ErrorNotificationParams;
  "serverRequest/resolved": ServerRequestResolvedParams;
  "host/notification/show": HostNotificationShowParams;
  "host/notification/close": HostNotificationCloseParams;
  "host/browser/viewFrames": HostBrowserViewFramesParams;
  "host/browser/lease/release": HostBrowserLeaseReleaseParams;
  "browser/webrtcSignal": BrowserWebrtcSignalParams;
  "browser/frame": BrowserFrameParams;
  "visualize/changed": VisualizeChangedParams;
  "modelProxy/run/event": ModelProxyRunEventParams;
  "model/proxy/cancel": ModelProxyCancelParams;
  "model/proxy/tail": ModelProxyTailParams;
  "connections/ssh/askpass": SshAskpass;
  "connections/ssh/progress": SshProgress;
  "connections/ssh/cleanupProgress": SshCleanupProgressParams;
  "connections/ssh/serverLoginUpdated": SshServerLoginUpdatedParams;
  "connections/notice": ConnectionsNoticeParams;
  "connections/signIn": ConnectionsSignInParams;
  "setup/hostRequest": SetupHostRequestParams;
  "voice/transcription/progress": VoiceTranscriptionProgressParams;
  "app/snapshot": AppSnapshotParams;
  "thread/started": ThreadStartedParams;
  "thread/summary/updated": ThreadSummaryUpdatedParams;
  "thread/deleted": ThreadIdParams;
  "thread/unlisted": ThreadIdParams;
  "thread/archived": ThreadIdParams;
  "thread/unarchived": ThreadIdParams;
  "warning": WarningParams;
  "configWarning": WarningParams;
  "ui/openRequested": UiOpenRequestedParams;
  "ui/settings/changed": UiSettingsChangedParams;
  "ui/providerModels/changed": UiProviderModelsChangedParams;
  "ui/relayPayloadRefused": UiRelayPayloadRefusedParams;
  "import/progress/updated": ImportProgressUpdatedParams;
  "storage/clean/updated": StorageCleanUpdatedParams;
  "storage/summary/updated": StorageSummaryUpdatedParams;
  "desktopPet/state/changed": DesktopPetStateChangedParams;
  "remote/pointer": RemotePointerParams;
  "core/drain": CoreDrainParams;
  "config/updated": SectionUpdate;
  "project/updated": SectionUpdate;
  "agent/pool/updated": SectionUpdate;
  "agent/list/updated": SectionUpdate;
  "agent/botOrder/updated": SectionUpdate;
  "model/presets/updated": SectionUpdate;
  "model/catalog/updated": SectionUpdate;
  "workflow/list/updated": SectionUpdate;
  "webSearch/updated": SectionUpdate;
  "toolModules/updated": SectionUpdate;
  "account/updated": SectionUpdate;
  "usage/updated": SectionUpdate;
  "shellJobs/host/updated": SectionUpdate;
  "shell/prompts/updated": SectionUpdate;
  "terminal/activity/updated": SectionUpdate;
  "terminal/tabs/updated": SectionUpdate;
  "remote/state/updated": SectionUpdate;
  "notice/updated": SectionUpdate;
  "update/status/updated": SectionUpdate;
  "host/state/updated": SectionUpdate;
  "computer/updated": SectionUpdate;
  "approval/inbox/updated": SectionUpdate;
  "core/state/updated": SectionUpdate;
  "core/health/updated": SectionUpdate;
  "migration/progress": SectionUpdate;
  "catalog/index/updated": SectionUpdate;
  "review/diff/updated": SectionUpdate;
  "feed/snapshot": FeedSnapshotParams;
  "fs/changed": FsChangedParams;
  "search/updated": SearchUpdatedParams;
  "search/completed": SearchCompletedParams;
  "process/outputDelta": ProcessOutputDeltaParams;
  "process/exited": ProcessExitedParams;
  "login/updated": LoginUpdatedParams;
  "git/status/updated": SectionUpdate;
  "lsp/status/updated": SectionUpdate;
  "lsp/diagnostics/updated": SectionUpdate;
  "media/job/updated": SectionUpdate;
  "system/ports/updated": SectionUpdate;
  "connections/updated": SectionUpdate;
};

/** The method tables (same content as `schema/method_table.json`): per client
 * method its scope, class, mutation, opScope and origins, with wire field paths. */
export const methodTable = {
  "clientMethods": [
    {
      "class": "C0",
      "method": "initialize",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v1::InitializeParams",
      "result": "v1::InitializeResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "app/subscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::feed::AppSubscribeParams",
      "result": "v2::feed::AppSubscribeResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "feed/subscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::feed::FeedSubscribeParams",
      "result": "v2::feed::FeedSubscribeResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "feed/unsubscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::feed::FeedUnsubscribeParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "feed/heads",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::feed::FeedHeadsParams",
      "result": "v2::feed::FeedHeadsResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "op/status",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::op::OpStatusParams",
      "result": "v2::op::OpStatusResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "blob/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::op::BlobReadParams",
      "result": "v2::op::BlobReadResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "blob/put",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::op::BlobPutParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "digest",
        "kind": "keyed",
        "namespace": "blobUpload"
      }
    },
    {
      "class": "C1",
      "method": "model/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ModelListParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "feedback/upload",
      "mutation": {
        "domain": "feedback",
        "kind": "op"
      },
      "opScope": {
        "domain": "feedback",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "FeedbackUploadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "approval/provideSecret",
      "mutation": {
        "domain": "approval",
        "kind": "op"
      },
      "opScope": {
        "domain": "approval",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::approval::ApprovalProvideSecretParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "shell/prompt/answer",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::shell_prompt::ShellPromptAnswerParams",
      "result": "v2::shell_prompt::ShellPromptReplyResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "shell/prompt/provideSecret",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::shell_prompt::ShellPromptProvideSecretParams",
      "result": "v2::shell_prompt::ShellPromptReplyResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "shell/prompt/act",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::shell_prompt::ShellPromptActParams",
      "result": "v2::shell_prompt::ShellPromptReplyResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "channel/call",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "args.sessionId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::domain::ChannelCallParams",
      "result": "JsonValue",
      "scope": {
        "kind": "channelCall"
      }
    },
    {
      "class": "C2",
      "method": "route/set",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RouteSetParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "fast/set",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "FastSetParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "thread/start",
      "mutation": {
        "domain": "core",
        "kind": "op"
      },
      "opScope": {
        "domain": "core",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadStartParams",
      "result": "v2::thread::ThreadStartResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "thread/resume",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadResumeParams",
      "result": "v2::thread::ThreadResumeResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "thread/unsubscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadIdParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadListParams",
      "result": "v2::thread::ThreadListResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadReadParams",
      "result": "v2::thread::ThreadReadResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/turns/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::thread::ThreadTurnsListParams",
      "result": "v2::thread::ThreadTurnsListResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/items/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadItemsListParams",
      "result": "v2::thread::ThreadItemsListResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/items/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadItemsReadParams",
      "result": "v2::thread::ThreadItemsReadResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/attachment/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::thread::ThreadPageParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/modelMessages/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::thread::ThreadModelMessagesListParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/finalAnswer/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::thread::ThreadFinalAnswerReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "thread/readState/update",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadReadStateUpdateParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C3",
      "method": "thread/search",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadSearchParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "thread/name/set",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadNameSetParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/metadata/update",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadMetadataUpdateParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/archive",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadOpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/unarchive",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadOpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/delete",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadDeleteParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/fork",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadForkParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/continueInModel",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadContinueInModelParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C1",
      "method": "thread/window/set",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadWindowSetParams",
      "result": "v2::thread::ThreadWindowSetResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/rewindTargets/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadRewindTargetsListParams",
      "result": "v2::thread::ThreadRewindTargetsListResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "thread/rewind",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadRewindParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C1",
      "method": "thread/undo/preview",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadUndoPreviewParams",
      "result": "v2::thread::ThreadUndoPreviewResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "thread/undo",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadUndoParams",
      "result": "v2::thread::ThreadUndoResponse",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/undo/abandon",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadUndoAbandonParams",
      "result": "v2::thread::ThreadUndoResponse",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/repair",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadRepairParams",
      "result": "v2::thread::ThreadRepairResponse",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/clear",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadClearParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/compact/start",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadCompactStartParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/queue/delete",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadQueueDeleteParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/approval/answerNotification",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::approval::ThreadApprovalAnswerNotificationParams",
      "result": "v2::approval::ThreadApprovalAnswerNotificationResponse",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/approval/answer",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::approval::ThreadApprovalAnswerParams",
      "result": "v2::approval::ThreadApprovalAnswerResponse",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/goal/set",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadGoalSetParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/goal/clear",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadOpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/goal/control",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadGoalControlParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/quotaResume/schedule",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadOpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/quotaResume/cancel",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadOpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/backgroundTerminals/terminate",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadBackgroundTerminalParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/backgroundTerminals/release",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadBackgroundTerminalParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "thread/backgroundTerminals/clean",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadOpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C1",
      "method": "thread/backgroundTerminals/output",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::ThreadBackgroundTerminalOutputParams",
      "result": "v2::thread::ThreadBackgroundTerminalOutputResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "turn/start",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::TurnStartParams",
      "result": "v2::thread::TurnStartResponse",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C0",
      "method": "turn/interrupt",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::TurnInterruptParams",
      "result": "v2::thread::TurnInterruptResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C0",
      "method": "turn/steer",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::TurnSteerParams",
      "result": "v2::thread::TurnSteerResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "turn/takeover",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::TurnTakeoverParams",
      "result": "v2::thread::TurnTakeoverResponse",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C2",
      "method": "turn/retryFailed",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::thread::TurnRetryFailedParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C1",
      "method": "thread/contextStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadContextStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "statusline/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::statusline::StatuslineReadParams",
      "result": "v2::statusline::StatuslineReadResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/getSessionUsage",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadGetSessionUsageParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/getSessionWorktreeWork",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadGetSessionWorktreeWorkParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/inheritancePreflight",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadInheritancePreflightParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/listShellJobs",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadListShellJobsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/listStoppableShellJobs",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadListStoppableShellJobsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "thread/getBranchMenu",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadGetBranchMenuParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "thread/askSide",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadAskSideParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/cancelSide",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadCancelSideParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/agentControl",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadAgentControlParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/switchContext",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadSwitchContextParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/setCwd",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadSetCwdParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/setEffort",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadSetEffortParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/setToolMode",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadSetToolModeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/setWorkflow",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadSetWorkflowParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/setOrchestrationMode",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadSetOrchestrationModeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/setOutputStyle",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadSetOutputStyleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/revertTurnReview",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadRevertTurnReviewParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/revertTurnReviewFile",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadRevertTurnReviewFileParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/revertTurnChanges",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadRevertTurnChangesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/reapplyTurnChanges",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadReapplyTurnChangesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/clearSessionChangeHistory",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadClearSessionChangeHistoryParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/stageAttachmentOriginal",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadStageAttachmentOriginalParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/resizeImage",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadResizeImageParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/imageRecovery",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadImageRecoveryParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/pushNotice",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadPushNoticeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/setProgressHint",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadSetProgressHintParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/rememberPromptHistory",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "field": "threadId",
        "kind": "thread"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadRememberPromptHistoryParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "thread"
      }
    },
    {
      "class": "C1",
      "method": "thread/restoreOlderTranscript",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadRestoreTranscriptParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "thread/restoreNewerTranscript",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ThreadRestoreTranscriptParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "config/getSettingsSnapshot",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ConfigGetSettingsSnapshotParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C2",
      "method": "thread/requestWorktree",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadRequestWorktreeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/mergeWorkspace",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadMergeWorkspaceParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "thread/selectBranch",
      "mutation": {
        "domain": "thread",
        "kind": "op"
      },
      "opScope": {
        "domain": "thread",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ThreadSelectBranchParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "project/inspectProjectBranch",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectInspectProjectBranchParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "project/getProjectBranchMenu",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectGetProjectBranchMenuParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "project/getProjectConnectors",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectGetProjectConnectorsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "project/getProjectUndoSnapshots",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectGetProjectUndoSnapshotsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "project/listWorktrees",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectListWorktreesParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "project/previewWorktreeCleanup",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectPreviewWorktreeCleanupParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "project/selectProjectBranch",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectSelectProjectBranchParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/mergeProjectBranch",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectMergeProjectBranchParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/manageProjectBranch",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectManageProjectBranchParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/removeWorktree",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectRemoveWorktreeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/pruneWorktrees",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectPruneWorktreesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/deleteWorktree",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectDeleteWorktreeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/restoreWorktree",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectRestoreWorktreeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/keepWorktree",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectKeepWorktreeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/setArchivedSessionWorktrees",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProjectSetArchivedSessionWorktreesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/setProjectConnectorEnabled",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectSetProjectConnectorEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "project/clearProjectUndoSnapshots",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectClearProjectUndoSnapshotsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "agent/agentDefinitionPresence",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "AgentAgentDefinitionPresenceParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/archivedAgentIdentities",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentArchivedAgentIdentitiesParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getAgentDefinition",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetAgentDefinitionParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getAgentAvatarImage",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetAgentAvatarImageParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getAgentConnectors",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetAgentConnectorsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getAgentAlwaysAllowedTools",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetAgentAlwaysAllowedToolsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getAgentConnectorTools",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetAgentConnectorToolsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getAgentPermissions",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetAgentPermissionsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getLeadPersona",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetLeadPersonaParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getLeadAgentBody",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetLeadAgentBodyParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getLeadStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetLeadStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getLeadHomeRoute",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "AgentGetLeadHomeRouteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "agent/getLeadAppearance",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentGetLeadAppearanceParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "agent/saveAgentDefinition",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSaveAgentDefinitionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/deleteAgentDefinition",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentDeleteAgentDefinitionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/restoreAgentDefinition",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentRestoreAgentDefinitionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/resetAgentDefinition",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentResetAgentDefinitionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/purgeAgentDefinition",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "AgentPurgeAgentDefinitionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/setAgentConnectors",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSetAgentConnectorsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/setAgentConnectorEnabled",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSetAgentConnectorEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/setAgentConnectorToolPermission",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSetAgentConnectorToolPermissionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/setAgentPermission",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSetAgentPermissionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/recordAgentApprovalAudit",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "AgentRecordAgentApprovalAuditParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/saveLeadPersona",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSaveLeadPersonaParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/saveLeadAgentBody",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSaveLeadAgentBodyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/setLeadCreated",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSetLeadCreatedParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/saveLeadIdentity",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSaveLeadIdentityParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "agent/setLeadAppearance",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentSetLeadAppearanceParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "config/getBotOrder",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetBotOrderParams",
      "result": "BotOrder",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C2",
      "method": "config/setBotOrder",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetBotOrderParams",
      "result": "BotOrder",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "agent/home/open",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentHomeOpenParams",
      "result": "JsonValue",
      "scope": {
        "field": "agentId",
        "kind": "keyed",
        "namespace": "agentHome"
      }
    },
    {
      "class": "C2",
      "method": "agent/home/reset",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentHomeResetParams",
      "result": "JsonValue",
      "scope": {
        "field": "agentId",
        "kind": "keyed",
        "namespace": "agentHome"
      }
    },
    {
      "class": "C1",
      "method": "agent/memory/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "AgentMemoryListParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "agent/memory/delete",
      "mutation": {
        "domain": "agent",
        "kind": "op"
      },
      "opScope": {
        "domain": "agent",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "AgentMemoryDeleteParams",
      "result": "JsonValue",
      "scope": {
        "field": "agentId",
        "kind": "keyed",
        "namespace": "agentMemory"
      }
    },
    {
      "class": "C1",
      "method": "agent/pool/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AgentPoolListParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "room/create",
      "mutation": {
        "domain": "room",
        "kind": "op"
      },
      "opScope": {
        "domain": "room",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RoomCreateParams",
      "result": "JsonValue",
      "scope": {
        "key": "room",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "room/update",
      "mutation": {
        "domain": "room",
        "kind": "op"
      },
      "opScope": {
        "domain": "room",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RoomUpdateParams",
      "result": "JsonValue",
      "scope": {
        "key": "room",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "room/continue",
      "mutation": {
        "domain": "room",
        "kind": "op"
      },
      "opScope": {
        "domain": "room",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RoomContinueParams",
      "result": "JsonValue",
      "scope": {
        "key": "room",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "room/leave",
      "mutation": {
        "domain": "room",
        "kind": "op"
      },
      "opScope": {
        "domain": "room",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RoomLeaveParams",
      "result": "JsonValue",
      "scope": {
        "key": "room",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "room/send",
      "mutation": {
        "domain": "room",
        "kind": "op"
      },
      "opScope": {
        "domain": "room",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RoomSendParams",
      "result": "JsonValue",
      "scope": {
        "key": "room",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "room/reset",
      "mutation": {
        "domain": "room",
        "kind": "op"
      },
      "opScope": {
        "domain": "room",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RoomResetParams",
      "result": "JsonValue",
      "scope": {
        "key": "room",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "room/remove",
      "mutation": {
        "domain": "room",
        "kind": "op"
      },
      "opScope": {
        "domain": "room",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RoomRemoveParams",
      "result": "JsonValue",
      "scope": {
        "key": "room",
        "kind": "global"
      }
    },
    {
      "class": "C1",
      "method": "instructions/listInstructionFiles",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsListInstructionFilesParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "instructions/getInstructionFile",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsGetInstructionFileParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "instructions/saveInstructionFile",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsSaveInstructionFileParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/resetInstructionFile",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsResetInstructionFileParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/setInstructionFiles",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsSetInstructionFilesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "instructions/getHarnessMeta",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsGetHarnessMetaParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "instructions/saveHarnessMeta",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsSaveHarnessMetaParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/resetHarnessCategory",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsResetHarnessCategoryParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/saveModelRule",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsSaveModelRuleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/deleteModelRule",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsDeleteModelRuleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/saveSystemRule",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsSaveSystemRuleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/deleteSystemRule",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsDeleteSystemRuleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "instructions/previewHarness",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsPreviewHarnessParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "instructions/previewModelRuleMatches",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsPreviewModelRuleMatchesParams",
      "result": "InstructionsPreviewModelRuleMatchesResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "instructions/listHarnessTools",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsListHarnessToolsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "instructions/saveProjectInstruction",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsSaveProjectInstructionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "instructions/deleteProjectInstruction",
      "mutation": {
        "domain": "instructions",
        "kind": "op"
      },
      "opScope": {
        "domain": "instructions",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "InstructionsDeleteProjectInstructionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "connector/listConnectorTools",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConnectorListConnectorToolsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connector/addConnectorAccount",
      "mutation": {
        "domain": "connector",
        "kind": "op"
      },
      "opScope": {
        "domain": "connector",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConnectorAddConnectorAccountParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "config/getAutoClear",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetAutoClearParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getCacheWarmingSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetCacheWarmingSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getCompactionSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetCompactionSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getDeveloperSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetDeveloperSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getOutputStyle",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetOutputStyleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getOrchestrationMode",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetOrchestrationModeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getConfiguredOrchestrationMode",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetConfiguredOrchestrationModeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getProfile",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetProfileParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getRecapSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetRecapSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getSessionTitleSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetSessionTitleSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getHeartbeatSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetHeartbeatSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getReactionSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetReactionSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getSystemShell",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetSystemShellParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getTheme",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetThemeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getToolModuleSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetToolModuleSettingsParams",
      "result": "mixdog_protocol::ToolModuleSettings",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getUpdateSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetUpdateSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getWorktreeSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetWorktreeSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/listOutputStyles",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigListOutputStylesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getNetworkProxy",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetNetworkProxyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/testNetworkProxy",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigTestNetworkProxyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/getWorkflowPack",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigGetWorkflowPackParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C1",
      "method": "config/isSetupRequestActive",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigIsSetupRequestActiveParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrSharedRead"
      }
    },
    {
      "class": "C2",
      "method": "config/setAutoUpdate",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetAutoUpdateParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setCacheWarmingEnabled",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetCacheWarmingEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setRecapEnabled",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetRecapEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setAiSessionTitles",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetAiSessionTitlesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setHeartbeatEnabled",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetHeartbeatEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setReactionsEnabled",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetReactionsEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setWebSearchEnabled",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetWebSearchEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setMemoryToolsEnabled",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetMemoryToolsEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setAutoClear",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetAutoClearParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setCompactionSettings",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetCompactionSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setDeveloperOption",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetDeveloperOptionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setProfile",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetProfileParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setHeartbeatInterval",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetHeartbeatIntervalParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setSystemShell",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetSystemShellParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setTheme",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetThemeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setWebSearchRoute",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetWebSearchRouteParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setAutoEffortBase",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetAutoEffortBaseParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setAutoEffortJudge",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetAutoEffortJudgeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setBuiltinToolEnabled",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetBuiltinToolEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/installBuiltinFeature",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigInstallBuiltinFeatureParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setWorktreeSettings",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetWorktreeSettingsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setNetworkProxy",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetNetworkProxyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/saveWorkflowPack",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSaveWorkflowPackParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/createWorkflow",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigCreateWorkflowParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/deleteWorkflow",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigDeleteWorkflowParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setModelPreferences",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetModelPreferencesParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/skipOnboarding",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSkipOnboardingParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/completeOnboarding",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigCompleteOnboardingParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/saveStarterGuideState",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSaveStarterGuideStateParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/claimSetupRequest",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigClaimSetupRequestParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/completeSetupRequest",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigCompleteSetupRequestParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "config/setExtensionScope",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ConfigSetExtensionScopeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "config",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C1",
      "method": "config/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::config::ConfigReadParams",
      "result": "v2::config::ConfigReadResponse",
      "scope": {
        "key": "config",
        "kind": "sharedRead"
      }
    },
    {
      "class": "C2",
      "method": "config/value/write",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::config::ConfigValueWriteParams",
      "result": "v2::config::ConfigWriteResponse",
      "scope": {
        "key": "config",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "config/batchWrite",
      "mutation": {
        "domain": "config",
        "kind": "op"
      },
      "opScope": {
        "domain": "config",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::config::ConfigBatchWriteParams",
      "result": "v2::config::ConfigWriteResponse",
      "scope": {
        "key": "config",
        "kind": "global"
      }
    },
    {
      "class": "C1",
      "method": "channel/getChannelSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ChannelGetChannelSettingsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "channel/getChannelSetup",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelGetChannelSetupParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "channel/getChannelWorkerStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ChannelGetChannelWorkerStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "channel/setWebhookConfig",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelSetWebhookConfigParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/saveSchedule",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelSaveScheduleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/deleteSchedule",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelDeleteScheduleParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/setScheduleEnabled",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelSetScheduleEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/runScheduleNow",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelRunScheduleNowParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/runWebhookNow",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelRunWebhookNowParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/retryRoutineDelivery",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelRetryRoutineDeliveryParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/testWebhook",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelTestWebhookParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/saveWebhook",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelSaveWebhookParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/deleteWebhook",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelDeleteWebhookParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "channel/setWebhookEnabled",
      "mutation": {
        "domain": "channel",
        "kind": "op"
      },
      "opScope": {
        "domain": "channel",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ChannelSetWebhookEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "import/getConversationImportJobs",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ImportGetConversationImportJobsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "import/listImportableConversations",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ImportListImportableConversationsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "import/startConversationImport",
      "mutation": {
        "domain": "import",
        "kind": "op"
      },
      "opScope": {
        "domain": "import",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ImportStartConversationImportParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "import/cancelConversationImport",
      "mutation": {
        "domain": "import",
        "kind": "op"
      },
      "opScope": {
        "domain": "import",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ImportCancelConversationImportParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "import/registerConversationImportFile",
      "mutation": {
        "domain": "import",
        "kind": "op"
      },
      "opScope": {
        "domain": "import",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ImportRegisterConversationImportFileParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "media/getMediaDefault",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaGetMediaDefaultParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/getMediaJob",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaGetMediaJobParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/getMediaPins",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaGetMediaPinsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/listMediaAssets",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaListMediaAssetsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/listMediaBoards",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaListMediaBoardsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/listMediaLanes",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaListMediaLanesParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/readMediaAsset",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaReadMediaAssetParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/resolveMediaFile",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "MediaResolveMediaFileParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "media/startMediaJob",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaStartMediaJobParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/cancelMediaJob",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaCancelMediaJobParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/deleteMediaAsset",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaDeleteMediaAssetParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/deleteMediaAssets",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaDeleteMediaAssetsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/createMediaBoard",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaCreateMediaBoardParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/renameMediaBoard",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaRenameMediaBoardParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/deleteMediaBoard",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaDeleteMediaBoardParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/setMediaAssetBoard",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaSetMediaAssetBoardParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/setMediaDefault",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaSetMediaDefaultParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/setMediaPin",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaSetMediaPinParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/cacheMediaThumbnail",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaCacheMediaThumbnailParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/openMediaAsset",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaOpenMediaAssetParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "media/openMediaFolder",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaOpenMediaFolderParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "media/getMediaPrice",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MediaGetMediaPriceParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "media/getDreaminaConnector",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "MediaGetDreaminaConnectorParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "media/setDreaminaConnector",
      "mutation": {
        "domain": "media",
        "kind": "op"
      },
      "opScope": {
        "domain": "media",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "MediaSetDreaminaConnectorParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "mcp/getMcpServerConfig",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpGetMcpServerConfigParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "mcp/getMcpOAuthLoginStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpGetMcpOAuthLoginStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "mcp/mcpStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpMcpStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "mcp/addMcpServer",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpAddMcpServerParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/saveMcpServer",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpSaveMcpServerParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/removeMcpServer",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpRemoveMcpServerParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/setMcpServerEnabled",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpSetMcpServerEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/reconnectMcp",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpReconnectMcpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/beginMcpOAuthLogin",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpBeginMcpOAuthLoginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/cancelMcpOAuthLogin",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpCancelMcpOAuthLoginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/completeMcpOAuthLogin",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpCompleteMcpOAuthLoginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/signOutMcpServer",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpSignOutMcpServerParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/probeMcpServerAuth",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpProbeMcpServerAuthParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "mcp/enablePluginMcp",
      "mutation": {
        "domain": "mcp",
        "kind": "op"
      },
      "opScope": {
        "domain": "mcp",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "McpEnablePluginMcpParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "account/getOAuthProviderLoginStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountGetOAuthProviderLoginStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "account/listWebSearchModels",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountListWebSearchModelsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "account/getQuotaHistory",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountGetQuotaHistoryParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "account/authenticateProvider",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountAuthenticateProviderParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/beginOAuthProviderLogin",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountBeginOAuthProviderLoginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/completeOAuthProviderLogin",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountCompleteOAuthProviderLoginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/cancelOAuthProviderLogin",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountCancelOAuthProviderLoginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/loginOAuthProvider",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountLoginOAuthProviderParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/forgetProviderAuth",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountForgetProviderAuthParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/updateProviderAccounts",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountUpdateProviderAccountsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/saveProviderApiKey",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountSaveProviderApiKeyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/saveCustomProvider",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountSaveCustomProviderParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/saveCustomProviderKey",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountSaveCustomProviderKeyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/removeCustomProvider",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountRemoveCustomProviderParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/updateCustomProviderModel",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountUpdateCustomProviderModelParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/testCustomProvider",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountTestCustomProviderParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/checkCustomProviderKeyEnv",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountCheckCustomProviderKeyEnvParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/discoverCustomProviderModels",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountDiscoverCustomProviderModelsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/saveOpenAIUsageSessionKey",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountSaveOpenAIUsageSessionKeyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/consumeCodexRateLimitResetCredit",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountConsumeCodexRateLimitResetCreditParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "account/refreshProviderSetup",
      "mutation": {
        "domain": "account",
        "kind": "op"
      },
      "opScope": {
        "domain": "account",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "AccountRefreshProviderSetupParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "localProvider/searchLocalProviderModels",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "LocalProviderSearchLocalProviderModelsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "localProvider/inspectHuggingFaceModel",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "LocalProviderInspectHuggingFaceModelParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "localProvider/getLocalProviderModelDetails",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderGetLocalProviderModelDetailsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/installLocalProviderModel",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderInstallLocalProviderModelParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/startLocalProviderInstallation",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderStartLocalProviderInstallationParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/cancelLocalProviderInstallation",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderCancelLocalProviderInstallationParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/discardLocalProviderInstallation",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderDiscardLocalProviderInstallationParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/setLocalProviderIdleTtl",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderSetLocalProviderIdleTtlParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/setLocalProviderContext",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderSetLocalProviderContextParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/registerHuggingFaceModel",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "LocalProviderRegisterHuggingFaceModelParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/startLocalProviderModelMaintenance",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderStartLocalProviderModelMaintenanceParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/deleteLocalProviderModel",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderDeleteLocalProviderModelParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "localProvider/checkLocalProviderRuntimeUpdate",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderCheckLocalProviderRuntimeUpdateParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/installLocalProviderRuntimeUpdate",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderInstallLocalProviderRuntimeUpdateParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "localProvider/revertLocalProviderRuntime",
      "mutation": {
        "domain": "localProvider",
        "kind": "op"
      },
      "opScope": {
        "domain": "localProvider",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LocalProviderRevertLocalProviderRuntimeParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "usage/getUsageDashboard",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "UsageGetUsageDashboardParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "usage/getUsageStats",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "UsageGetUsageStatsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "usage/getUsageRequests",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "UsageGetUsageRequestsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "update/getUpdateStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "UpdateGetUpdateStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "update/checkForUpdate",
      "mutation": {
        "domain": "update",
        "kind": "op"
      },
      "opScope": {
        "domain": "update",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "UpdateCheckForUpdateParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "update/runUpdateNow",
      "mutation": {
        "domain": "update",
        "kind": "op"
      },
      "opScope": {
        "domain": "update",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "UpdateRunUpdateNowParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "update/desktop/command",
      "mutation": {
        "domain": "update",
        "kind": "op"
      },
      "opScope": {
        "domain": "update",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::host::UpdateDesktopCommandParams",
      "result": "JsonValue",
      "scope": {
        "key": "update",
        "kind": "global"
      }
    },
    {
      "class": "C1",
      "method": "voice/getVoiceStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "VoiceGetVoiceStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "voice/toggleVoice",
      "mutation": {
        "domain": "voice",
        "kind": "op"
      },
      "opScope": {
        "domain": "voice",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "VoiceToggleVoiceParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "voice/setVoiceVocabulary",
      "mutation": {
        "domain": "voice",
        "kind": "op"
      },
      "opScope": {
        "domain": "voice",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "VoiceSetVoiceVocabularyParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "voice/transcribeAudio",
      "mutation": {
        "domain": "voice",
        "kind": "op"
      },
      "opScope": {
        "domain": "voice",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "VoiceTranscribeAudioParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "key": "voice",
        "kind": "threadOrGlobal"
      }
    },
    {
      "class": "C2",
      "method": "voice/prepareTranscription",
      "mutation": {
        "domain": "voice",
        "kind": "op"
      },
      "opScope": {
        "domain": "voice",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "VoicePrepareTranscriptionParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "tidy/getTidyEngineStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TidyGetTidyEngineStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "tidy/getTidyInstallStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TidyGetTidyInstallStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "storage/getStorageSummary",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::storage::StorageGetStorageSummaryParams",
      "result": "v2::storage::StorageSummary",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "storage/listStorageItems",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::storage::StorageListStorageItemsParams",
      "result": "v2::storage::StorageItems",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "storage/previewStorageClean",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::storage::StoragePreviewStorageCleanParams",
      "result": "v2::storage::StorageCleanPreview",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "storage/cleanStorage",
      "mutation": {
        "domain": "storage",
        "kind": "op"
      },
      "opScope": {
        "domain": "storage",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::storage::StorageCleanStorageParams",
      "result": "v2::storage::StorageCleanStarted",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "storage/cancelStorageClean",
      "mutation": {
        "domain": "storage",
        "kind": "op"
      },
      "opScope": {
        "domain": "storage",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::storage::StorageCancelStorageCleanParams",
      "result": "v2::storage::StorageCleanCancelled",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "stats/getSharedStats",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::stats::StatsGetSharedStatsParams",
      "result": "v2::stats::SharedStats",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "stats/getCreditedPeople",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::stats::StatsGetCreditedPeopleParams",
      "result": "v2::stats::CreditedPeople",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "stats/lookIn",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::stats::StatsLookInParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "stats/previewStatsReport",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::stats::StatsPreviewStatsReportParams",
      "result": "v2::stats::StatsReportPreview",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "stats/setStatsSharing",
      "mutation": {
        "domain": "stats",
        "kind": "op"
      },
      "opScope": {
        "domain": "stats",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::stats::StatsSetStatsSharingParams",
      "result": "v2::stats::StatsSharing",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "skills/skillsStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsSkillsStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "skills/skillContent",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsSkillContentParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "skills/getDisabledSkills",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsGetDisabledSkillsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "skills/addSkill",
      "mutation": {
        "domain": "skills",
        "kind": "op"
      },
      "opScope": {
        "domain": "skills",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsAddSkillParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "skills/saveSkill",
      "mutation": {
        "domain": "skills",
        "kind": "op"
      },
      "opScope": {
        "domain": "skills",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsSaveSkillParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "skills/removeSkill",
      "mutation": {
        "domain": "skills",
        "kind": "op"
      },
      "opScope": {
        "domain": "skills",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsRemoveSkillParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "skills/reloadSkills",
      "mutation": {
        "domain": "skills",
        "kind": "op"
      },
      "opScope": {
        "domain": "skills",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsReloadSkillsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "skills/setDisabledSkills",
      "mutation": {
        "domain": "skills",
        "kind": "op"
      },
      "opScope": {
        "domain": "skills",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsSetDisabledSkillsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "skills/setSkillEnabled",
      "mutation": {
        "domain": "skills",
        "kind": "op"
      },
      "opScope": {
        "domain": "skills",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SkillsSetSkillEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "plugins/pluginsStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "PluginsPluginsStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "plugins/addPlugin",
      "mutation": {
        "domain": "plugins",
        "kind": "op"
      },
      "opScope": {
        "domain": "plugins",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "PluginsAddPluginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "plugins/updatePlugin",
      "mutation": {
        "domain": "plugins",
        "kind": "op"
      },
      "opScope": {
        "domain": "plugins",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "PluginsUpdatePluginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "plugins/setPluginEnabled",
      "mutation": {
        "domain": "plugins",
        "kind": "op"
      },
      "opScope": {
        "domain": "plugins",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "PluginsSetPluginEnabledParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "plugins/removePlugin",
      "mutation": {
        "domain": "plugins",
        "kind": "op"
      },
      "opScope": {
        "domain": "plugins",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "PluginsRemovePluginParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "plugins/reloadPlugins",
      "mutation": {
        "domain": "plugins",
        "kind": "op"
      },
      "opScope": {
        "domain": "plugins",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "PluginsReloadPluginsParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "tools/toolsStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ToolsToolsStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "memory/memoryControl",
      "mutation": {
        "domain": "memory",
        "kind": "op"
      },
      "opScope": {
        "domain": "memory",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MemoryMemoryControlParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "memory/recall",
      "mutation": {
        "domain": "memory",
        "kind": "op"
      },
      "opScope": {
        "domain": "memory",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "MemoryRecallParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "diagnostics/runDoctor",
      "mutation": {
        "domain": "diagnostics",
        "kind": "op"
      },
      "opScope": {
        "domain": "diagnostics",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DiagnosticsRunDoctorParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C2",
      "method": "diagnostics/repairDoctor",
      "mutation": {
        "domain": "diagnostics",
        "kind": "op"
      },
      "opScope": {
        "domain": "diagnostics",
        "field": "threadId",
        "kind": "threadOrDomain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DiagnosticsRepairDoctorParams",
      "result": "JsonValue",
      "scope": {
        "field": "threadId",
        "kind": "threadOrNone"
      }
    },
    {
      "class": "C1",
      "method": "project/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectListParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "sharedRead"
      }
    },
    {
      "class": "C1",
      "method": "project/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProjectReadParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "sharedRead"
      }
    },
    {
      "class": "C2",
      "method": "project/create",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectCreateParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "project/touch",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectTouchParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "project/update",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectUpdateParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "project/delete",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectDeleteParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "project/ensureDirectory",
      "mutation": {
        "domain": "project",
        "kind": "op"
      },
      "opScope": {
        "domain": "project",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProjectEnsureDirectoryParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "global"
      }
    },
    {
      "class": "C1",
      "method": "project/directory",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectDirectoryParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "sharedRead"
      }
    },
    {
      "class": "C1",
      "method": "project/recoveryDirectory",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProjectRecoveryDirectoryParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "sharedRead"
      }
    },
    {
      "class": "C1",
      "method": "project/taskWorkspace",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectTaskWorkspaceParams",
      "result": "JsonValue",
      "scope": {
        "key": "project",
        "kind": "sharedRead"
      }
    },
    {
      "class": "C3",
      "method": "project/codeGraph",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectCodeGraphParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/listDir",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsListDirParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/readText",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsReadTextParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/writeText",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsWriteTextParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/writeTextBatch",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsWriteTextBatchParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/stat",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsStatParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/create",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsCreateParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/rename",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsRenameParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/move",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsMoveParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/copy",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsCopyParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/trash",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsTrashParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/entryPath",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsEntryPathParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/readLocal",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsReadLocalParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/statLocal",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsStatLocalParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/browseDirs",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsBrowseDirsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C3",
      "method": "projectFs/searchText",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsSearchTextParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C3",
      "method": "projectFs/replaceText",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsReplaceTextParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/recovery",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsRecoveryParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/backup/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsBackupReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/backup/write",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsBackupWriteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/backup/delete",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsBackupDeleteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/workspaceFile/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProjectFsWorkspaceFileReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "projectFs/workspaceFile/write",
      "mutation": {
        "domain": "projectFs",
        "kind": "op"
      },
      "opScope": {
        "domain": "projectFs",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProjectFsWorkspaceFileWriteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/readEditorSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsReadEditorSettingsParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/captureSnapshot",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsCaptureSnapshotParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/localPageUrl",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsLocalPageUrlParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/localPage/virtual",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_files::ProjectFsLocalPageVirtualParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/grant/describe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_files::ProjectFsGrantDescribeParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/grant/redeem",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_files::ProjectFsGrantRedeemParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/localPage/revokeOwner",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_files::ProjectFsLocalPageRevokeOwnerParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/localPage/origin",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_files::ProjectFsLocalPageOriginParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/localPage/assetType",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_files::ProjectFsLocalPageAssetTypeParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/previewFile",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsPreviewFileParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "projectFs/previewRange",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "ProjectFsPreviewRangeParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "fs/watch",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "FsWatchParams",
      "result": "v2::feed::Subscription",
      "scope": {
        "field": "watchId",
        "kind": "fsWatch"
      }
    },
    {
      "class": "C1",
      "method": "fs/unwatch",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "FsUnwatchParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "watchId",
        "kind": "fsWatch"
      }
    },
    {
      "class": "C3",
      "method": "search/start",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SearchStartParams",
      "result": "v2::feed::Subscription",
      "scope": {
        "field": "sessionId",
        "kind": "fuzzySession"
      }
    },
    {
      "class": "C1",
      "method": "search/update",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SearchUpdateParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "sessionId",
        "kind": "fuzzySession"
      }
    },
    {
      "class": "C1",
      "method": "search/stop",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "SearchStopParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "sessionId",
        "kind": "fuzzySession"
      }
    },
    {
      "class": "C1",
      "method": "transfer/beginRead",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::domain::TransferBeginReadParams",
      "result": "v2::domain::TransferBeginReadResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C3",
      "method": "transfer/beginZip",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TransferBeginZipParams",
      "result": "v2::domain::TransferBeginReadResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/serverDownload/begin",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::server_download::TransferServerDownloadBeginParams",
      "result": "v2::server_download::TransferServerDownloadBeginResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/serverDownload/step",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::server_download::TransferServerDownloadIdParams",
      "result": "v2::server_download::TransferServerDownloadStepResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/serverDownload/finish",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::server_download::TransferServerDownloadIdParams",
      "result": "v2::server_download::TransferServerDownloadFinishResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/serverDownload/abort",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::server_download::TransferServerDownloadIdParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/serverDownload/check",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::server_download::TransferServerDownloadCheckParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/readRange",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TransferReadRangeParams",
      "result": "v2::op::BlobReadResponse",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/authorizeRead",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "relay"
      ],
      "params": "TransferAuthorizeReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/redeemGrant",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "relay"
      ],
      "params": "TransferRedeemGrantParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/finishRead",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "relay"
      ],
      "params": "TransferFinishReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/endRead",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TransferEndReadParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "transfer/beginWrite",
      "mutation": {
        "domain": "transfer",
        "kind": "op"
      },
      "opScope": {
        "domain": "transfer",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TransferBeginWriteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "transfer/writeChunk",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TransferWriteChunkParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "transferId",
        "kind": "keyed",
        "namespace": "transferUpload"
      }
    },
    {
      "class": "C2",
      "method": "transfer/commit",
      "mutation": {
        "domain": "transfer",
        "kind": "op"
      },
      "opScope": {
        "domain": "transfer",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TransferCommitParams",
      "result": "JsonValue",
      "scope": {
        "field": "transferId",
        "kind": "keyed",
        "namespace": "transferUpload"
      }
    },
    {
      "class": "C2",
      "method": "transfer/abort",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TransferAbortParams",
      "result": "JsonValue",
      "scope": {
        "field": "transferId",
        "kind": "keyed",
        "namespace": "transferUpload"
      }
    },
    {
      "class": "C1",
      "method": "transfer/trash/info",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TransferTrashInfoParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "transfer/trash/entry",
      "mutation": {
        "domain": "transfer",
        "kind": "op"
      },
      "opScope": {
        "domain": "transfer",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TransferTrashEntryParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "transfer/grant/mint",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "relay"
      ],
      "params": "TransferGrantMintParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "lsp/subscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LspSubscribeParams",
      "result": "v2::feed::Subscription",
      "scope": {
        "field": "root",
        "kind": "keyed",
        "namespace": "lsp"
      }
    },
    {
      "class": "C1",
      "method": "lsp/unsubscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LspSubscribeParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "root",
        "kind": "keyed",
        "namespace": "lsp"
      }
    },
    {
      "class": "C1",
      "method": "lsp/document",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LspDocumentParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "lsp/request",
      "mutation": {
        "domain": "lsp",
        "kind": "op"
      },
      "opScope": {
        "domain": "lsp",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "LspRequestParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "document/preview",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "DocumentPreviewParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "document/previewPages",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DocumentPreviewPagesParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "document/libreOfficeStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DocumentLibreOfficeStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "document/installLibreOffice",
      "mutation": {
        "domain": "document",
        "kind": "op"
      },
      "opScope": {
        "domain": "document",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DocumentInstallLibreOfficeParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/status",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/branches",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitBranchesParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/log",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitLogParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/show",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitShowParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/showDiff",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitShowDiffParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/showFile",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitShowFileParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/diff",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitDiffParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/stashList",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitStashListParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/requestContext",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitRequestContextParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/cliStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitCliStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/globalConfig/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitGlobalConfigReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/watch",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "GitWatchParams",
      "result": "v2::feed::Subscription",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "git/unwatch",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "GitUnwatchParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "git/stage",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitStageParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/unstage",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitUnstageParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/commit",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitCommitParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/commitPaths",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitCommitPathsParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/amend",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitAmendParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/undoLastCommit",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitUndoLastCommitParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/push",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitPushParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/pull",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitPullParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/fetch",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitFetchParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/sync",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitSyncParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/stash",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitStashParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/stashPop",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitStashPopParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/stashApply",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitStashApplyParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/stashDrop",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitStashDropParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/createTag",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitCreateTagParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/deleteTag",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitDeleteTagParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/deleteBranch",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitDeleteBranchParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/renameBranch",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitRenameBranchParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/resetToCommit",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitResetToCommitParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/revertCommit",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitRevertCommitParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/revertFile",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitRevertFileParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/cherryPickCommit",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitCherryPickCommitParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/applyPatch",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitApplyPatchParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/ignore",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitIgnoreParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/continue",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitContinueParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/abortOperation",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitAbortOperationParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "git/globalConfig/write",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitGlobalConfigWriteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "git/cli/install",
      "mutation": {
        "domain": "git",
        "kind": "op"
      },
      "opScope": {
        "domain": "git",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GitCliInstallParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/status",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/account",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubAccountParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "github/login/start",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubLoginStartParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/login/status",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubLoginStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "github/login/openBrowser",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubLoginOpenBrowserParams",
      "result": "JsonValue",
      "scope": {
        "field": "flowId",
        "kind": "keyed",
        "namespace": "githubLogin"
      }
    },
    {
      "class": "C2",
      "method": "github/login/cancel",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubLoginCancelParams",
      "result": "JsonValue",
      "scope": {
        "field": "flowId",
        "kind": "keyed",
        "namespace": "githubLogin"
      }
    },
    {
      "class": "C2",
      "method": "github/logout",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubLogoutParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "github/install",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubInstallParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "github/request",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubRequestParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/starStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubStarStatusParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "github/star",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubStarParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/pr/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubPrListParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/pr/view",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubPrViewParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/pr/diff",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubPrDiffParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "github/pr/defaultBranch",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubPrDefaultBranchParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "github/pr/create",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubPrCreateParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "github/pr/checkout",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubPrCheckoutParams",
      "result": "JsonValue",
      "scope": {
        "field": "cwd",
        "kind": "repo"
      }
    },
    {
      "class": "C2",
      "method": "github/pr/merge",
      "mutation": {
        "domain": "github",
        "kind": "op"
      },
      "opScope": {
        "domain": "github",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "GithubPrMergeParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "review/diff/get",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::domain::ReviewDiffGetParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "process/spawn",
      "mutation": {
        "domain": "process",
        "kind": "op"
      },
      "opScope": {
        "domain": "process",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::domain::ProcessSpawnParams",
      "result": "v2::feed::Subscription",
      "scope": {
        "field": "processHandle",
        "kind": "process"
      }
    },
    {
      "class": "C2",
      "method": "process/kill",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProcessKillParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "processHandle",
        "kind": "process"
      }
    },
    {
      "class": "C2",
      "method": "process/resizePty",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProcessResizePtyParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "processHandle",
        "kind": "process"
      }
    },
    {
      "class": "C2",
      "method": "process/writeStdin",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "ProcessWriteStdinParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "processHandle",
        "kind": "process"
      }
    },
    {
      "class": "C2",
      "method": "terminal/ensure",
      "mutation": {
        "domain": "terminal",
        "kind": "op"
      },
      "opScope": {
        "domain": "terminal",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TerminalEnsureParams",
      "result": "JsonValue",
      "scope": {
        "field": "tabId",
        "kind": "terminalOrNone"
      }
    },
    {
      "class": "C2",
      "method": "terminal/attach",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TerminalAttachParams",
      "result": "JsonValue",
      "scope": {
        "field": "tabId",
        "kind": "terminal"
      }
    },
    {
      "class": "C1",
      "method": "terminal/profiles",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TerminalProfilesParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "terminal/focus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TerminalFocusParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "tabId",
        "kind": "terminal"
      }
    },
    {
      "class": "C2",
      "method": "terminal/pause",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TerminalPauseParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "tabId",
        "kind": "terminal"
      }
    },
    {
      "class": "C2",
      "method": "terminal/resume",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "TerminalResumeParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "tabId",
        "kind": "terminal"
      }
    },
    {
      "class": "C2",
      "method": "terminal/dispose",
      "mutation": {
        "domain": "terminal",
        "kind": "op"
      },
      "opScope": {
        "domain": "terminal",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "TerminalDisposeParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "field": "tabId",
        "kind": "terminal"
      }
    },
    {
      "class": "C1",
      "method": "system/ports/subscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "SystemPortsSubscribeParams",
      "result": "v2::feed::Subscription",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "system/ports/unsubscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "SystemPortsUnsubscribeParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/subscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsSubscribeParams",
      "result": "v2::feed::Subscription",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/unsubscribe",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsUnsubscribeParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsNoParams",
      "result": "Vec<SshHost>",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/rename",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsRenameParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/forget",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsIdParams",
      "result": "SshForgetResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/open",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsIdParams",
      "result": "SshConnectResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/configHosts",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsNoParams",
      "result": "Vec<SshConfigHost>",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/inspect",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshInspectParams",
      "result": "SshInspection",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/connect",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshConnectParams",
      "result": "SshConnectResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/cancel",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshCancelParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/askpassReply",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshAskpassReplyParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/cleanup",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshCleanupParams",
      "result": "SshCleanupResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/updateSettings",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshUpdateSettingsParams",
      "result": "SshHost",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/diagnosticsLog",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshDiagnosticsRefParams",
      "result": "SshLogView",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/diagnosticsCopy",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshDiagnosticsRefParams",
      "result": "SshDiagnosticsText",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLog",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshDiagnosticsRefParams",
      "result": "SshServerLog",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLogins",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsIdParams",
      "result": "SshServerLogins",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLoginBegin",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshServerLoginProviderParams",
      "result": "SshServerLoginFlow",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLoginStatus",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshServerLoginFlowParams",
      "result": "SshServerLoginFlow",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLoginComplete",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshServerLoginCompleteParams",
      "result": "SshServerLoginFlow",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLoginCancel",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshServerLoginFlowParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLoginSaveKey",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshServerLoginSaveKeyParams",
      "result": "SshServerLogins",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLoginLogout",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshServerLoginProviderParams",
      "result": "SshServerLogins",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/serverLoginRemoveCustom",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshServerLoginProviderParams",
      "result": "SshServerLogins",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ssh/openEphemeral",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "SshOpenEphemeralParams",
      "result": "SshConnectResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/link/get",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionIdParams",
      "result": "Option<ConnectionLinkView>",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/link/retry",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionIdParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/link/retryNow",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionIdParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/link/requestSignIn",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionIdParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ports/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionIdParams",
      "result": "ServerPortsView",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ports/forward",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "PortsForwardParams",
      "result": "PortForward",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ports/stop",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "PortsStopParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/ports/dismiss",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "PortsDismissParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/restore/get",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsNoParams",
      "result": "ConnectionsRestoreState",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/restore/set",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsRestoreState",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/restore/progress",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsNoParams",
      "result": "Vec<ServerRestoreProgress>",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "connections/endpoint",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionIdParams",
      "result": "ConnectionEndpoint",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteHosts/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsNoParams",
      "result": "Vec<RemoteHost>",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteHosts/redeemCode",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "RemoteHostRedeemParams",
      "result": "RemoteHostRedeemed",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteHosts/rename",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsRenameParams",
      "result": "RemoteHost",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteHosts/forget",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsIdParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteHosts/touch",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "ConnectionsIdParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteHosts/presence",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "RemoteHostPresenceParams",
      "result": "RemoteHostPresenceResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/setEnabled",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessSetEnabledParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/setName",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessSetNameParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/setClientAlias",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessSetClientAliasParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/rotate",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessRotateParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/resolveClaim",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessResolveClaimParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/pairCode",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessPairCodeParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/revokeClient",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessRevokeClientParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/settleOwedControllerKeys",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessSettleOwedControllerKeysParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/deliverScreenControllerKey",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RemoteAccessDeliverScreenControllerKeyParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C1",
      "method": "remoteAccess/pushPublicKey",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RemoteAccessPushPublicKeyParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/registerPushSubscription",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RemoteAccessRegisterPushSubscriptionParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/removePushSubscription",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RemoteAccessRemovePushSubscriptionParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/registerNativePush",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RemoteAccessRegisterNativePushParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/removeNativePush",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RemoteAccessRemoveNativePushParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "remoteAccess/activate",
      "mutation": {
        "domain": "remoteAccess",
        "kind": "op"
      },
      "opScope": {
        "domain": "remoteAccess",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "RemoteAccessActivateParams",
      "result": "JsonValue",
      "scope": {
        "key": "remoteAccess",
        "kind": "global"
      }
    },
    {
      "class": "C1",
      "method": "remoteAccess/state",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "RemoteAccessStateParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "pcAccess/readiness",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::pc_access::PcAccessReadinessParams",
      "result": "v2::pc_access::PcAccessReadiness",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "pcAccess/approve",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::pc_access::PcAccessApproveParams",
      "result": "v2::pc_access::PcAccessApproval",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "migrate/profile/status",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::migrate_profile::MigrateProfileStatusParams",
      "result": "v2::migrate_profile::MigrateProfileStatus",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "migrate/profile/adopt",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::migrate_profile::MigrateProfileAdoptParams",
      "result": "v2::migrate_profile::MigrateProfileAdopted",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/link/resolve",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DesktopLinkResolveParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/link/resolvePath",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DesktopLinkResolvePathParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/attachment/resolve",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DesktopAttachmentParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/attachment/stage",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DesktopAttachmentParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/workflowConfig/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "DesktopWorkflowConfigReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/fonts/list",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "DesktopFontsListParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/localLink/open",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopLocalLinkOpenParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktop/attachment/write",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopAttachmentWriteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/attachment/thumbnail",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::desktop_residual_b::DesktopAttachmentThumbnailParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktop/launchVersion/record",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopLaunchVersionRecordParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktop/launchVersion/acknowledge",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopLaunchVersionAcknowledgeParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C1",
      "method": "desktop/modelBootstrap/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopModelBootstrapReadParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktop/nativeToolCache/gc",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopNativeToolCacheGcParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktop/userFile/write",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopUserFileWriteParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktop/computer/inputAccess/request",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_residual_b::DesktopComputerInputAccessRequestParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktopPet/state/read",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_pet::DesktopPetStateReadParams",
      "result": "v2::desktop_pet::DesktopPetPrefs",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktopPet/state/write",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_pet::DesktopPetStateWriteParams",
      "result": "v2::desktop_pet::DesktopPetPrefs",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "desktopPet/placement/resolve",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::desktop_pet::DesktopPetPlacementResolveParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "browser/command",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "BrowserCommandParams",
      "result": "JsonValue",
      "scope": {
        "field": "input",
        "kind": "keyed",
        "namespace": "browserInput"
      }
    },
    {
      "class": "C2",
      "method": "visualize/command",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "VisualizeCommandParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "computer/userControl",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::host::ComputerUserControlParams",
      "result": "v2::host::ComputerUserControlResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "computer/bridge/run",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::host::ComputerBridgeRunParams",
      "result": "v2::host::ComputerBridgeRunResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "computer/bridge/abort",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::host::ComputerBridgeAbortParams",
      "result": "v2::host::ComputerBridgeAbortResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "browser/bridge/run",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::host::BrowserBridgeRunParams",
      "result": "v2::host::BrowserBridgeRunResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "browser/bridge/turn",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::host::BrowserBridgeTurnParams",
      "result": "v2::host::BrowserBridgeRunResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "browser/bridge/abort",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::host::BrowserBridgeAbortParams",
      "result": "v2::host::BrowserBridgeAbortResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "dev/computer/run",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "v2::computer_host::DevComputerRunParams",
      "result": "v2::computer_host::DevComputerRunResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "notify/test",
      "mutation": {
        "domain": "notify",
        "kind": "op"
      },
      "opScope": {
        "domain": "notify",
        "kind": "domain"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "NotifyTestParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "notify/state",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "NotifyStateParams",
      "result": "NotifyStateResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "ui/settings/announce",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::config::UiSettingsChangedParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "ui/providerModels/announce",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh",
        "relay"
      ],
      "params": "v2::config::UiProviderModelsChangedParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "host/claim",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::host::HostClaimParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "key": "host",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "host/state/set",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::host::HostStateSetParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "key": "host",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "host/remoteTarget/set",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::host::HostRemoteTargetSetParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "key": "host",
        "kind": "global"
      }
    },
    {
      "class": "C2",
      "method": "host/humanOnly/begin",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::host::HostHumanOnlyBeginParams",
      "result": "v2::host::HostHumanOnlyBeginResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "host/humanOnly/end",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::host::HostHumanOnlyEndParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "takeover/ready",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::takeover::TakeoverReadyParams",
      "result": "v2::takeover::TakeoverReadyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "takeover/state",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::takeover_state::TakeoverStateParams",
      "result": "v2::takeover_state::TakeoverStateResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "test/browserEngine/run",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local"
      ],
      "params": "BrowserEngineTestRunParams",
      "result": "BrowserEngineTestRunResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "browser/webrtcSignal",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "relay"
      ],
      "params": "v2::host::BrowserWebrtcSignalParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "browser/stream",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "relay"
      ],
      "params": "v2::host::BrowserStreamParams",
      "result": "v2::feed::EmptyResult",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "browser/screenDisplays",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "relay"
      ],
      "params": "v2::host::ScreenDisplaysParams",
      "result": "JsonValue",
      "scope": {
        "kind": "none"
      }
    },
    {
      "class": "C2",
      "method": "modelProxy/run",
      "mutation": {
        "kind": "none"
      },
      "opScope": {
        "kind": "none"
      },
      "origins": [
        "local",
        "ssh"
      ],
      "params": "v2::host::ModelProxyRunParams",
      "result": "v2::host::ModelProxyResult",
      "scope": {
        "kind": "none"
      }
    }
  ],
  "clientNotifications": [
    {
      "delivery": null,
      "method": "initialized",
      "params": "()"
    },
    {
      "delivery": null,
      "method": "terminal/input",
      "params": "TerminalInputParams"
    },
    {
      "delivery": null,
      "method": "terminal/resize",
      "params": "TerminalResizeParams"
    },
    {
      "delivery": null,
      "method": "process/input",
      "params": "ProcessInputParams"
    },
    {
      "delivery": null,
      "method": "client/activity",
      "params": "ClientActivityParams"
    },
    {
      "delivery": null,
      "method": "client/draftRoute",
      "params": "ClientDraftRouteParams"
    },
    {
      "delivery": null,
      "method": "client/perfLog",
      "params": "ClientPerfLogParams"
    },
    {
      "delivery": null,
      "method": "host/power",
      "params": "HostPowerParams"
    },
    {
      "delivery": null,
      "method": "host/update/report",
      "params": "HostUpdateReportParams"
    },
    {
      "delivery": null,
      "method": "host/browser/surface",
      "params": "HostBrowserSurfaceParams"
    },
    {
      "delivery": null,
      "method": "host/screen/displaysChanged",
      "params": "ScreenDisplaysParams"
    },
    {
      "delivery": null,
      "method": "host/screen/indicator/stop",
      "params": "ScreenIndicatorStopParams"
    },
    {
      "delivery": null,
      "method": "host/browser/page",
      "params": "HostBrowserPageParams"
    },
    {
      "delivery": null,
      "method": "host/browser/frame",
      "params": "HostBrowserFrameParams"
    },
    {
      "delivery": null,
      "method": "host/browser/events",
      "params": "HostBrowserEventsParams"
    },
    {
      "delivery": null,
      "method": "host/browser/page/facts",
      "params": "HostBrowserPageFactsParams"
    },
    {
      "delivery": null,
      "method": "host/browser/userInput",
      "params": "HostBrowserUserInputParams"
    },
    {
      "delivery": null,
      "method": "browser/streamAck",
      "params": "BrowserStreamAckParams"
    },
    {
      "delivery": null,
      "method": "host/notification/clicked",
      "params": "HostNotificationClickedParams"
    },
    {
      "delivery": null,
      "method": "host/window/closed",
      "params": "HostWindowClosedParams"
    },
    {
      "delivery": null,
      "method": "computer/pointerReleased",
      "params": "ComputerPointerReleasedParams"
    },
    {
      "delivery": null,
      "method": "host/computer/scopeReport",
      "params": "HostComputerScopeReportParams"
    },
    {
      "delivery": null,
      "method": "model/proxy/event",
      "params": "ModelProxyEventParams"
    },
    {
      "delivery": null,
      "method": "model/proxy/heartbeat",
      "params": "ModelProxyHeartbeatParams"
    },
    {
      "delivery": null,
      "method": "modelProxy/cancel",
      "params": "ModelProxyRunCancelParams"
    },
    {
      "delivery": null,
      "method": "ui/newTab/created",
      "params": "UiNewTabCreatedParams"
    },
    {
      "delivery": null,
      "method": "ui/screenSessions/changed",
      "params": "UiScreenSessionsChangedParams"
    },
    {
      "delivery": null,
      "method": "remote/connectionTimeline",
      "params": "RemoteConnectionTimelineParams"
    },
    {
      "delivery": null,
      "method": "setup/declined",
      "params": "SetupDeclinedParams"
    },
    {
      "delivery": null,
      "method": "voice/transcription/cancel",
      "params": "VoiceTranscriptionCancelParams"
    }
  ],
  "serverNotifications": [
    {
      "delivery": "thread",
      "method": "thread/snapshot",
      "params": "ThreadSnapshotParams"
    },
    {
      "delivery": "thread",
      "method": "thread/closed",
      "params": "ThreadIdParams"
    },
    {
      "delivery": "thread",
      "method": "thread/status/changed",
      "params": "ThreadStatusChangedParams"
    },
    {
      "delivery": "thread",
      "method": "thread/stage/updated",
      "params": "ThreadStageUpdatedParams"
    },
    {
      "delivery": "thread",
      "method": "thread/name/updated",
      "params": "ThreadNameUpdatedParams"
    },
    {
      "delivery": "thread",
      "method": "thread/tokenUsage/updated",
      "params": "TokenUsageUpdatedParams"
    },
    {
      "delivery": "thread",
      "method": "thread/goal/updated",
      "params": "ThreadValueParams"
    },
    {
      "delivery": "thread",
      "method": "thread/goal/cleared",
      "params": "ThreadIdParams"
    },
    {
      "delivery": "thread",
      "method": "thread/queue/changed",
      "params": "ThreadQueueChangedParams"
    },
    {
      "delivery": "thread",
      "method": "turn/started",
      "params": "TurnNotificationParams"
    },
    {
      "delivery": "thread",
      "method": "turn/completed",
      "params": "TurnNotificationParams"
    },
    {
      "delivery": "thread",
      "method": "thread/notification",
      "params": "ThreadNotificationParams"
    },
    {
      "delivery": "thread",
      "method": "thread/modelRequest/updated",
      "params": "ModelRequestUpdatedParams"
    },
    {
      "delivery": "thread",
      "method": "thread/toolBatch/updated",
      "params": "ToolBatchUpdatedParams"
    },
    {
      "delivery": "thread",
      "method": "item/started",
      "params": "ItemNotificationParams"
    },
    {
      "delivery": "thread",
      "method": "item/completed",
      "params": "ItemNotificationParams"
    },
    {
      "delivery": "thread",
      "method": "item/agentMessage/delta",
      "params": "ItemDeltaParams"
    },
    {
      "delivery": "thread",
      "method": "item/reasoning/textDelta",
      "params": "ItemDeltaParams"
    },
    {
      "delivery": "thread",
      "method": "item/reasoning/summaryTextDelta",
      "params": "ItemDeltaParams"
    },
    {
      "delivery": "thread",
      "method": "thread/historyReset",
      "params": "ThreadHistoryResetParams"
    },
    {
      "delivery": "thread",
      "method": "thread/transcript/changed",
      "params": "ThreadTranscriptChangedParams"
    },
    {
      "delivery": "thread",
      "method": "thread/window/changed",
      "params": "ThreadWindowChangedParams"
    },
    {
      "delivery": "thread",
      "method": "thread/frame",
      "params": "ThreadFrameParams"
    },
    {
      "delivery": "thread",
      "method": "thread/runtime/updated",
      "params": "ThreadSectionParams<ThreadRuntime>"
    },
    {
      "delivery": "thread",
      "method": "thread/route/updated",
      "params": "ThreadSectionParams<ThreadRoute>"
    },
    {
      "delivery": "thread",
      "method": "thread/context/updated",
      "params": "ThreadSectionParams<ThreadContext>"
    },
    {
      "delivery": "thread",
      "method": "thread/todo/updated",
      "params": "ThreadSectionParams<Option<JsonValue>>"
    },
    {
      "delivery": "thread",
      "method": "thread/quotaResume/updated",
      "params": "ThreadSectionParams<Option<QuotaResume>>"
    },
    {
      "delivery": "thread",
      "method": "thread/agents/updated",
      "params": "ThreadSectionParams<ThreadAgents>"
    },
    {
      "delivery": "thread",
      "method": "thread/shellJobs/updated",
      "params": "ThreadSectionParams<JsonValue>"
    },
    {
      "delivery": "thread",
      "method": "thread/workflow/updated",
      "params": "ThreadSectionParams<ThreadWorkflow>"
    },
    {
      "delivery": "thread",
      "method": "thread/workspace/updated",
      "params": "ThreadSectionParams<Option<JsonValue>>"
    },
    {
      "delivery": "thread",
      "method": "thread/approvals/updated",
      "params": "ThreadSectionParams<ThreadApprovals>"
    },
    {
      "delivery": "thread",
      "method": "thread/promptRestore",
      "params": "ThreadSectionParams<Option<PromptRestore>>"
    },
    {
      "delivery": "thread",
      "method": "thread/pendingUndo/updated",
      "params": "ThreadSectionParams<Option<PendingUndoState>>"
    },
    {
      "delivery": "thread",
      "method": "thread/undoScope/updated",
      "params": "ThreadSectionParams<String>"
    },
    {
      "delivery": "thread",
      "method": "thread/damage/updated",
      "params": "ThreadSectionParams<Option<ThreadDamage>>"
    },
    {
      "delivery": "thread",
      "method": "thread/providerAccount/changed",
      "params": "ThreadSectionParams<Option<ProviderAccountChange>>"
    },
    {
      "delivery": "thread",
      "method": "thread/promptHistory/updated",
      "params": "ThreadSectionParams<PromptHistoryChange>"
    },
    {
      "delivery": "thread",
      "method": "thread/remote/updated",
      "params": "ThreadSectionParams<bool>"
    },
    {
      "delivery": "thread",
      "method": "thread/setupUiRequest/updated",
      "params": "ThreadSectionParams<Option<SetupUiRequest>>"
    },
    {
      "delivery": "thread",
      "method": "thread/roomView/updated",
      "params": "ThreadSectionParams<Option<ThreadRoomView>>"
    },
    {
      "delivery": "connection",
      "method": "error",
      "params": "ErrorNotificationParams"
    },
    {
      "delivery": "connection",
      "method": "serverRequest/resolved",
      "params": "ServerRequestResolvedParams"
    },
    {
      "delivery": "connection",
      "method": "host/notification/show",
      "params": "HostNotificationShowParams"
    },
    {
      "delivery": "connection",
      "method": "host/notification/close",
      "params": "HostNotificationCloseParams"
    },
    {
      "delivery": "connection",
      "method": "host/browser/viewFrames",
      "params": "HostBrowserViewFramesParams"
    },
    {
      "delivery": "connection",
      "method": "host/browser/lease/release",
      "params": "HostBrowserLeaseReleaseParams"
    },
    {
      "delivery": "connection",
      "method": "browser/webrtcSignal",
      "params": "BrowserWebrtcSignalParams"
    },
    {
      "delivery": "connection",
      "method": "browser/frame",
      "params": "BrowserFrameParams"
    },
    {
      "delivery": "connection",
      "method": "visualize/changed",
      "params": "VisualizeChangedParams"
    },
    {
      "delivery": "connection",
      "method": "modelProxy/run/event",
      "params": "ModelProxyRunEventParams"
    },
    {
      "delivery": "connection",
      "method": "model/proxy/cancel",
      "params": "ModelProxyCancelParams"
    },
    {
      "delivery": "connection",
      "method": "model/proxy/tail",
      "params": "ModelProxyTailParams"
    },
    {
      "delivery": "connection",
      "method": "connections/ssh/askpass",
      "params": "SshAskpass"
    },
    {
      "delivery": "connection",
      "method": "connections/ssh/progress",
      "params": "SshProgress"
    },
    {
      "delivery": "connection",
      "method": "connections/ssh/cleanupProgress",
      "params": "SshCleanupProgressParams"
    },
    {
      "delivery": "connection",
      "method": "connections/ssh/serverLoginUpdated",
      "params": "SshServerLoginUpdatedParams"
    },
    {
      "delivery": "connection",
      "method": "connections/notice",
      "params": "ConnectionsNoticeParams"
    },
    {
      "delivery": "connection",
      "method": "connections/signIn",
      "params": "ConnectionsSignInParams"
    },
    {
      "delivery": "connection",
      "method": "setup/hostRequest",
      "params": "SetupHostRequestParams"
    },
    {
      "delivery": "connection",
      "method": "voice/transcription/progress",
      "params": "VoiceTranscriptionProgressParams"
    },
    {
      "delivery": "app",
      "method": "app/snapshot",
      "params": "AppSnapshotParams"
    },
    {
      "delivery": "app",
      "method": "thread/started",
      "params": "ThreadStartedParams"
    },
    {
      "delivery": "app",
      "method": "thread/summary/updated",
      "params": "ThreadSummaryUpdatedParams"
    },
    {
      "delivery": "app",
      "method": "thread/deleted",
      "params": "ThreadIdParams"
    },
    {
      "delivery": "app",
      "method": "thread/unlisted",
      "params": "ThreadIdParams"
    },
    {
      "delivery": "app",
      "method": "thread/archived",
      "params": "ThreadIdParams"
    },
    {
      "delivery": "app",
      "method": "thread/unarchived",
      "params": "ThreadIdParams"
    },
    {
      "delivery": "app",
      "method": "warning",
      "params": "WarningParams"
    },
    {
      "delivery": "app",
      "method": "configWarning",
      "params": "WarningParams"
    },
    {
      "delivery": "app",
      "method": "ui/openRequested",
      "params": "UiOpenRequestedParams"
    },
    {
      "delivery": "app",
      "method": "ui/settings/changed",
      "params": "UiSettingsChangedParams"
    },
    {
      "delivery": "app",
      "method": "ui/providerModels/changed",
      "params": "UiProviderModelsChangedParams"
    },
    {
      "delivery": "app",
      "method": "ui/relayPayloadRefused",
      "params": "UiRelayPayloadRefusedParams"
    },
    {
      "delivery": "app",
      "method": "import/progress/updated",
      "params": "crate::v2::import_progress::ImportProgressUpdatedParams"
    },
    {
      "delivery": "app",
      "method": "storage/clean/updated",
      "params": "crate::v2::storage::StorageCleanUpdatedParams"
    },
    {
      "delivery": "app",
      "method": "storage/summary/updated",
      "params": "crate::v2::storage::StorageSummaryUpdatedParams"
    },
    {
      "delivery": "app",
      "method": "desktopPet/state/changed",
      "params": "crate::v2::desktop_pet::DesktopPetStateChangedParams"
    },
    {
      "delivery": "app",
      "method": "remote/pointer",
      "params": "RemotePointerParams"
    },
    {
      "delivery": "app",
      "method": "core/drain",
      "params": "CoreDrainParams"
    },
    {
      "delivery": "app",
      "method": "config/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "project/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "agent/pool/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "agent/list/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "agent/botOrder/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "model/presets/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "model/catalog/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "workflow/list/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "webSearch/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "toolModules/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "account/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "usage/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "shellJobs/host/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "shell/prompts/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "terminal/activity/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "terminal/tabs/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "remote/state/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "notice/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "update/status/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "host/state/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "computer/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "approval/inbox/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "core/state/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "core/health/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "migration/progress",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "catalog/index/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "app",
      "method": "review/diff/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": "anyScoped",
      "method": "feed/snapshot",
      "params": "FeedSnapshotParams"
    },
    {
      "delivery": {
        "scoped": "fs"
      },
      "method": "fs/changed",
      "params": "FsChangedParams"
    },
    {
      "delivery": {
        "scoped": "search"
      },
      "method": "search/updated",
      "params": "SearchUpdatedParams"
    },
    {
      "delivery": {
        "scoped": "search"
      },
      "method": "search/completed",
      "params": "SearchCompletedParams"
    },
    {
      "delivery": {
        "scoped": "process"
      },
      "method": "process/outputDelta",
      "params": "ProcessOutputDeltaParams"
    },
    {
      "delivery": {
        "scoped": "process"
      },
      "method": "process/exited",
      "params": "ProcessExitedParams"
    },
    {
      "delivery": {
        "scoped": "login"
      },
      "method": "login/updated",
      "params": "LoginUpdatedParams"
    },
    {
      "delivery": {
        "scoped": "git"
      },
      "method": "git/status/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": {
        "scoped": "lsp"
      },
      "method": "lsp/status/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": {
        "scoped": "lsp"
      },
      "method": "lsp/diagnostics/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": {
        "scoped": "media"
      },
      "method": "media/job/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": {
        "scoped": "ports"
      },
      "method": "system/ports/updated",
      "params": "SectionUpdate"
    },
    {
      "delivery": {
        "scoped": "connections"
      },
      "method": "connections/updated",
      "params": "SectionUpdate"
    }
  ],
  "serverRequests": [
    {
      "method": "item/tool/requestApproval",
      "params": "ToolApprovalRequestParams",
      "requires": null,
      "result": "ToolApprovalDecision"
    },
    {
      "method": "item/tool/requestUserInput",
      "params": "UserInputRequestParams",
      "requires": null,
      "result": "ToolApprovalDecision"
    },
    {
      "method": "item/permissions/requestApproval",
      "params": "PermissionsRequestParams",
      "requires": null,
      "result": "ToolApprovalDecision"
    },
    {
      "method": "item/browser/requestApproval",
      "params": "BrowserApprovalRequestParams",
      "requires": null,
      "result": "ToolApprovalDecision"
    },
    {
      "method": "item/computer/requestApproval",
      "params": "ComputerApprovalRequestParams",
      "requires": null,
      "result": "ToolApprovalDecision"
    },
    {
      "method": "host/browser/command",
      "params": "HostCommandParams",
      "requires": "host.browser",
      "result": "JsonValue"
    },
    {
      "method": "host/browser/liveControl",
      "params": "HostBrowserLiveControlParams",
      "requires": "host.browser",
      "result": "JsonValue"
    },
    {
      "method": "host/browser/pages/resolve",
      "params": "HostBrowserPagesResolveParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPagesResolveResult"
    },
    {
      "method": "host/browser/pages/list",
      "params": "HostBrowserPagesListParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPagesListResult"
    },
    {
      "method": "host/browser/pages/close",
      "params": "HostBrowserPagesCloseParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPagesCloseResult"
    },
    {
      "method": "host/browser/pages/surface",
      "params": "HostBrowserPagesSurfaceParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPagesSurfaceResult"
    },
    {
      "method": "host/browser/page/navigate",
      "params": "HostBrowserPageNavigateParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageNavigateResult"
    },
    {
      "method": "host/browser/page/stop",
      "params": "HostBrowserPageStopParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageFactsResult"
    },
    {
      "method": "host/browser/page/eval",
      "params": "HostBrowserPageEvalParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageEvalResult"
    },
    {
      "method": "host/browser/page/read",
      "params": "HostBrowserPageReadParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageReadResult"
    },
    {
      "method": "host/browser/page/renderCheckpoint",
      "params": "HostBrowserPageRenderCheckpointParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageRenderCheckpointResult"
    },
    {
      "method": "host/browser/page/domQuiet",
      "params": "HostBrowserPageDomQuietParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageDomQuietResult"
    },
    {
      "method": "host/browser/page/dialog/answer",
      "params": "HostBrowserPageDialogAnswerParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageDialogAnswerResult"
    },
    {
      "method": "host/browser/page/sync",
      "params": "HostBrowserPageSyncParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPageSyncResult"
    },
    {
      "method": "host/browser/snapshot",
      "params": "HostBrowserSnapshotParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserSnapshotResult"
    },
    {
      "method": "host/browser/revision",
      "params": "HostBrowserRevisionParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserRevisionResult"
    },
    {
      "method": "host/browser/ref/call",
      "params": "HostBrowserRefCallParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserRefCallResult"
    },
    {
      "method": "host/browser/ref/mint",
      "params": "HostBrowserRefMintParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserRefMintResult"
    },
    {
      "method": "host/browser/input/batch",
      "params": "HostBrowserInputBatchParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserInputBatchResult"
    },
    {
      "method": "host/browser/screenshot",
      "params": "HostBrowserScreenshotParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserScreenshotResult"
    },
    {
      "method": "host/browser/cdp/send",
      "params": "HostBrowserCdpSendParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserCdpSendResult"
    },
    {
      "method": "host/browser/cookies",
      "params": "HostBrowserCookiesParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserCookiesResult"
    },
    {
      "method": "host/browser/storage",
      "params": "HostBrowserStorageParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserStorageResult"
    },
    {
      "method": "host/browser/initScripts",
      "params": "HostBrowserInitScriptsParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserInitScriptsResult"
    },
    {
      "method": "host/browser/intercept",
      "params": "HostBrowserInterceptParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserInterceptResult"
    },
    {
      "method": "host/browser/performance",
      "params": "HostBrowserPerformanceParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserPerformanceResult"
    },
    {
      "method": "host/browser/emulation",
      "params": "HostBrowserEmulationParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserEmulationResult"
    },
    {
      "method": "host/browser/downloads",
      "params": "HostBrowserDownloadsParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserDownloadsResult"
    },
    {
      "method": "host/browser/upload",
      "params": "HostBrowserUploadParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserUploadResult"
    },
    {
      "method": "host/browser/upload/receiver",
      "params": "HostBrowserUploadReceiverParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserUploadReceiverResult"
    },
    {
      "method": "host/browser/signIn",
      "params": "HostBrowserSignInParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserSignInResult"
    },
    {
      "method": "host/browser/credentials/fill",
      "params": "HostBrowserCredentialsFillParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserCredentialsFillResult"
    },
    {
      "method": "host/browser/turn",
      "params": "HostBrowserTurnParams",
      "requires": "host.browserEngine",
      "result": "HostBrowserTurnResult"
    },
    {
      "method": "host/screen/indicator",
      "params": "crate::v2::screen_indicator::ScreenIndicatorParams",
      "requires": "host.browser",
      "result": "crate::v2::screen_indicator::ScreenIndicatorResult"
    },
    {
      "method": "host/computer/capture",
      "params": "HostComputerCaptureParams",
      "requires": "host.computer",
      "result": "HostComputerCaptureResult"
    },
    {
      "method": "host/computer/displays",
      "params": "HostComputerDisplaysParams",
      "requires": "host.computer",
      "result": "Vec<HostComputerDisplay>"
    },
    {
      "method": "host/computer/foregroundLease",
      "params": "HostComputerForegroundLeaseParams",
      "requires": "host.computer",
      "result": "HostComputerForegroundLeaseResult"
    },
    {
      "method": "host/computer/internalWindows",
      "params": "HostComputerInternalWindowsParams",
      "requires": "host.computer",
      "result": "HostComputerInternalWindowsResult"
    },
    {
      "method": "host/computer/pointerFeedback",
      "params": "HostComputerPointerFeedbackParams",
      "requires": "host.computer",
      "result": "()"
    },
    {
      "method": "host/computer/pixels",
      "params": "HostComputerPixelsParams",
      "requires": "host.computer",
      "result": "HostComputerPixelsResult"
    },
    {
      "method": "host/computer/appWindows",
      "params": "HostComputerAppWindowsParams",
      "requires": "host.computer",
      "result": "HostComputerAppWindowsResult"
    },
    {
      "method": "host/computer/appInput",
      "params": "HostComputerAppInputParams",
      "requires": "host.computer",
      "result": "HostComputerAppInputResult"
    },
    {
      "method": "host/computer/cursorPrepare",
      "params": "HostComputerCursorPrepareParams",
      "requires": "host.computer",
      "result": "HostComputerCursorPrepareResult"
    },
    {
      "method": "host/computer/permissions",
      "params": "HostComputerPermissionsParams",
      "requires": "host.computer",
      "result": "HostComputerPermissionsResult"
    },
    {
      "method": "host/computer/processFate",
      "params": "HostComputerProcessFateParams",
      "requires": "host.computer",
      "result": "HostComputerProcessFateResult"
    },
    {
      "method": "host/computer/revokeScopes",
      "params": "HostComputerRevokeScopesParams",
      "requires": "host.computer",
      "result": "HostComputerRevokeScopesResult"
    },
    {
      "method": "host/computer/command",
      "params": "HostComputerCommandParams",
      "requires": "host.computer",
      "result": "HostComputerCommandResult"
    },
    {
      "method": "host/visualize/command",
      "params": "HostVisualizeCommandParams",
      "requires": "host.visualize",
      "result": "Option<JsonValue>"
    },
    {
      "method": "host/systemProxy/resolve",
      "params": "HostSystemProxyResolveParams",
      "requires": "host.systemProxy",
      "result": "HostSystemProxyResolveResponse"
    },
    {
      "method": "host/notification/status",
      "params": "HostNotificationStatusParams",
      "requires": "host.notifications",
      "result": "HostNotificationStatus"
    },
    {
      "method": "host/update/command",
      "params": "HostUpdateCommandParams",
      "requires": "host.updater",
      "result": "JsonValue"
    },
    {
      "method": "host/capture/fileSnapshot",
      "params": "HostFileSnapshotParams",
      "requires": "host.files",
      "result": "HostFileSnapshot"
    },
    {
      "method": "host/files/trashItem",
      "params": "HostFilesTrashItemParams",
      "requires": "host.files",
      "result": "JsonValue"
    },
    {
      "method": "host/window/open",
      "params": "HostWindowOpenParams",
      "requires": "host.windows",
      "result": "HostWindowOpenResult"
    },
    {
      "method": "host/window/close",
      "params": "HostWindowCloseParams",
      "requires": "host.windows",
      "result": "crate::v2::feed::EmptyResult"
    },
    {
      "method": "host/window/focus",
      "params": "HostWindowFocusParams",
      "requires": "host.windows",
      "result": "crate::v2::feed::EmptyResult"
    },
    {
      "method": "model/proxy/execute",
      "params": "ModelProxyExecuteParams",
      "requires": "modelProxy",
      "result": "ModelProxyResult"
    }
  ]
} as const;

export type MethodTable = typeof methodTable;
export type MethodSpec = MethodTable["clientMethods"][number];

/** The sentences of the connection code by stable code (same content as `schema/constants.json` `sshMessages`). */
export const sshMessages = {
  "client": [
    {
      "code": "server-not-ready",
      "english": "The server on {name} is not ready to accept connections. Try connecting again."
    },
    {
      "code": "server-not-ready-unnamed",
      "english": "The server is not ready to accept connections. Try connecting again."
    },
    {
      "code": "server-no-ssh-response",
      "english": "The server on {name} did not respond over SSH. Try connecting again."
    },
    {
      "code": "server-refused-app",
      "english": "The server on {name} did not accept this app: {error}"
    },
    {
      "code": "foreign-program-answered",
      "english": "Another program answered over SSH on {name} instead of the server the app started. The connection was stopped and nothing was sent to it. Connect again to start over."
    },
    {
      "code": "ssh-connection-not-ready",
      "english": "The SSH connection to {name} is not ready after {ms} ms."
    },
    {
      "code": "ssh-connection-closed",
      "english": "The SSH connection to {name} is closed."
    },
    {
      "code": "server-connection-closed",
      "english": "The connection to the server is closed."
    },
    {
      "code": "link-closed",
      "english": "The connection to {name} was closed."
    },
    {
      "code": "reconnect-off",
      "english": "Automatic reconnection is off for this server."
    },
    {
      "code": "folder-control-characters",
      "english": "The server folder must not contain control characters."
    },
    {
      "code": "folder-not-absolute",
      "english": "The server folder must be an absolute server path: {folder}"
    },
    {
      "code": "app-lacks-install-files",
      "english": "This app does not include the files needed to install on a server."
    },
    {
      "code": "app-older-than-server",
      "english": "This app ({client}) is older than the version on {display} ({server}). Update the app on this PC, then reconnect."
    },
    {
      "code": "server-version-mismatch",
      "english": "The version running on {display} ({server}) does not match this app ({client}). Reconnect to install the matching version on the server."
    },
    {
      "code": "password-refused",
      "english": "The password was not accepted. Check it and try again."
    },
    {
      "code": "passphrase-refused",
      "english": "The passphrase for the key was not accepted. Check it and try again."
    },
    {
      "code": "code-refused",
      "english": "The code was not accepted. Check it and try again."
    },
    {
      "code": "bootstrap-no-result",
      "english": "The server did not answer the install check. Try connecting again."
    },
    {
      "code": "bootstrap-no-platform",
      "english": "The server did not say which system it runs. Try connecting again."
    },
    {
      "code": "bootstrap-exited",
      "english": "The install check on the server stopped unexpectedly (status {status}). Try connecting again."
    },
    {
      "code": "server-runs-windows",
      "english": "The server runs Windows. Servers need Linux (x64 or arm64, glibc) or macOS (x64 or arm64)."
    },
    {
      "code": "server-system-unsupported",
      "english": "The server is {found}. Servers need Linux (x64 or arm64, glibc) or macOS (x64 or arm64)."
    },
    {
      "code": "install-id-unsafe",
      "english": "The install name is not a safe folder name: {id}"
    },
    {
      "code": "upload-needs-checksums",
      "english": "An upload needs the checksum of the files and of their bundle."
    },
    {
      "code": "install-no-gzip",
      "english": "gzip was not found on the server."
    },
    {
      "code": "install-no-tar",
      "english": "tar was not found on the server."
    },
    {
      "code": "install-no-checksum-tool",
      "english": "Neither sha256sum nor shasum was found on the server."
    },
    {
      "code": "upload-not-stored",
      "english": "The uploaded files could not be stored on the server."
    },
    {
      "code": "upload-checksum-mismatch",
      "english": "The uploaded files do not match their checksum."
    },
    {
      "code": "upload-folder-failed",
      "english": "The upload folder could not be created on the server."
    },
    {
      "code": "upload-not-unpacked",
      "english": "The uploaded files could not be unpacked on the server."
    },
    {
      "code": "upload-no-program",
      "english": "The uploaded files do not contain the server program."
    },
    {
      "code": "install-missing",
      "english": "The app is not installed on the server and must be uploaded."
    },
    {
      "code": "host-keys-unreadable",
      "english": "The SSH host keys saved on this PC could not be read: {error}"
    },
    {
      "code": "host-keys-newer-version",
      "english": "The SSH host keys saved on this PC were written by a newer version of the app. Update the app and try again. ({error})"
    },
    {
      "code": "host-keys-malformed",
      "english": "The SSH host keys saved on this PC contain an entry the app cannot read. Fix or remove that entry in the known_hosts file, then try again. ({error})"
    },
    {
      "code": "ssh-settings-not-updated",
      "english": "The SSH settings on this PC could not be updated: {error}"
    },
    {
      "code": "host-key-changed-while-confirming",
      "english": "The server presented another key while this one was being confirmed. Check the server again."
    },
    {
      "code": "host-key-revoked-while-confirming",
      "english": "This server's key was revoked while you were confirming it, so it was not saved. Check the server again."
    },
    {
      "code": "host-keys-changed-while-confirming",
      "english": "The saved host keys changed while you were confirming this key, so it was not saved. Check the server again."
    },
    {
      "code": "saved-entry-removal-failed",
      "english": "The saved entry for {name} could not be removed."
    },
    {
      "code": "server-upgrade-required",
      "english": "The app on the server ({server}) does not offer the connection this app needs. Remove it from the server and connect again to install a matching version."
    },
    {
      "code": "host-key-manual-edit",
      "english": "This host key is also listed in an entry the app did not add, or in several entries, so it cannot be replaced automatically. Edit the known_hosts file by hand, then try again. ({path})"
    },
    {
      "code": "ssh-config-unreadable",
      "english": "ssh could not read its configuration for this address."
    },
    {
      "code": "proxy-host-unreadable",
      "english": "The host name cannot be read through a proxy."
    },
    {
      "code": "no-key-to-save",
      "english": "There is no key to save."
    },
    {
      "code": "no-key-to-replace",
      "english": "There is no key to replace."
    },
    {
      "code": "server-not-saved",
      "english": "This SSH server is no longer saved."
    },
    {
      "code": "cleanup-nothing-running",
      "english": "Nothing was running on the server."
    },
    {
      "code": "cleanup-stopped",
      "english": "Stopped what was running on the server (process {pid})."
    },
    {
      "code": "cleanup-left-running",
      "english": "Left process {pid} running: it could not be confirmed as the app’s."
    },
    {
      "code": "cleanup-removed",
      "english": "Removed {removed}."
    },
    {
      "code": "cleanup-removed-kept",
      "english": "Removed {removed}; kept {kept}."
    },
    {
      "code": "cleanup-removed-nothing",
      "english": "Removed nothing."
    },
    {
      "code": "cleanup-removed-nothing-kept",
      "english": "Removed nothing; kept {kept}."
    },
    {
      "code": "connect-first",
      "english": "Connect to {name} to manage its logins."
    },
    {
      "code": "pc-accounts",
      "english": "{name} uses this PC's accounts. Switch it to server accounts to manage its logins."
    },
    {
      "code": "forward-connection-closed",
      "english": "The SSH connection is closed."
    },
    {
      "code": "forward-connection-not-ready",
      "english": "The SSH connection is not ready after {ms} ms."
    }
  ],
  "server": [
    {
      "code": "ensure-install-locked",
      "english": "Another installation on the server holds {lock} ({owner}). Try again when it has finished."
    },
    {
      "code": "ensure-install-missing",
      "english": "The app is not installed on the server (install {install}) and must be uploaded."
    },
    {
      "code": "ensure-checksum-mismatch",
      "english": "The uploaded files do not match their checksum (expected {expected}, got {actual})."
    },
    {
      "code": "ensure-unsafe-install-id",
      "english": "The install name is not a safe folder name: {id}"
    },
    {
      "code": "ensure-bad-version",
      "english": "The version is not valid: {version}"
    },
    {
      "code": "ensure-core-exited",
      "english": "The app stopped on the server (status {status}). {log}: {tail}"
    },
    {
      "code": "ensure-core-not-ready",
      "english": "The app did not become ready on the server within {seconds} s (it is still {state}). {log}: {tail}"
    },
    {
      "code": "ensure-controller-gone",
      "english": "The connection to the server closed while the app was starting; it was left starting."
    },
    {
      "code": "ensure-core-control",
      "english": "Managing the app on the server failed: {detail}"
    },
    {
      "code": "ensure-install-failed",
      "english": "The install on the server failed: {detail}"
    },
    {
      "code": "ensure-unproven",
      "english": "A process on the server could not be confirmed as the app’s, so it was left alone. {detail}"
    },
    {
      "code": "ensure-stop-failed",
      "english": "The app on the server (process {pid}) did not stop."
    },
    {
      "code": "ensure-client-outdated",
      "english": "This app (version {desktop_version}) is older than the version on the server (version {server_version}). Update the app on this PC."
    },
    {
      "code": "ensure-busy",
      "english": "The version on the server ({server_version}) is still running work. Wait for it to finish, or stop it."
    },
    {
      "code": "ensure-arguments",
      "english": "The server program was not given usable arguments: {detail}"
    }
  ]
} as const;
