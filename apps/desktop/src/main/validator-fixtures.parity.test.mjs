import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { DESKTOP_CAPABILITIES } from '../shared/contract-capabilities.ts';
import { ACTION_NAMESPACES } from '../../../../packages/protocol-client/src/actions/action-namespaces.mjs';
import { ACTION_OVERRIDES } from '../../../../packages/protocol-client/src/actions/action-overrides.mjs';
import { METHOD_ARGS } from '../../../../packages/protocol-client/src/actions/method-args.generated.mjs';
import {
  projectDisplayName,
  requiredAbortOptions,
  requiredFileSearchLimit,
  requiredLspDocumentInput,
  requiredLspRequestInput,
  requiredModelCatalogOptions,
  requiredModelSelection,
  requiredNewTaskDraft,
  requiredPromptContent,
  requiredSessionMessageCount,
  requiredSubmitOptions,
  requiredTextFileContent,
  requiredToolApprovalDecision,
  requiredWorkspaceSearchOptions,
  requiredWorkspaceTextWrites,
  sessionDisplayName,
} from './ipc-validation.ts';
import { requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';

// @test-input ../../../../native/core/crates/mixdog-app-protocol/src/boundary/validate/fixtures/
const FIXTURES = new URL(
  '../../../../native/core/crates/mixdog-app-protocol/src/boundary/validate/fixtures/',
  import.meta.url
);
const fixture = (name) => JSON.parse(readFileSync(fileURLToPath(new URL(name, FIXTURES)), 'utf8'));

// ---- the capability call a protocol method resolves to (the inverse of resolveAction) ----------------------------------

const ACTION_OF_METHOD = new Map();
for (const [namespace, actions] of Object.entries(ACTION_NAMESPACES)) {
  for (const action of actions) ACTION_OF_METHOD.set(`${namespace}/${action}`, action);
}
for (const action of Object.keys(ACTION_OVERRIDES)) {
  for (const args of [[], [{}], ['s', 'r'], [{ action: 'set' }], [{ action: 'clear' }]]) {
    try {
      const { method } = ACTION_OVERRIDES[action](args, { threadId: 't' });
      if (!ACTION_OF_METHOD.has(method)) ACTION_OF_METHOD.set(method, action);
    } catch {
      // a probe argument list this builder does not take
    }
  }
}

const CAPABILITIES = new Set(DESKTOP_CAPABILITIES);

const trimTrailing = (args) => {
  while (args.length && args[args.length - 1] === undefined) args.pop();
  return args;
};

/** The capability request the desktop's IPC carried for `method` with `params`; `null` when no capability resolves to it. */
function capabilityRequest(method, params) {
  const capability = ACTION_OF_METHOD.get(method);
  // A session action the desktop served on a channel of its own (delete, quota resume, fast mode, ...) had no capability call.
  if (!capability || !CAPABILITIES.has(capability)) return null;
  let args;
  switch (method) {
    case 'thread/rewind':
      args = [params.itemId];
      break;
    case 'turn/retryFailed':
      args = [params.threadId, params.turnKey];
      break;
    case 'thread/goal/set':
      args = [params.goal];
      break;
    case 'thread/goal/clear':
      args = [{ action: 'clear' }];
      break;
    case 'thread/name/set':
      args = [params.threadId, params.title];
      break;
    case 'thread/undo/preview':
      args = [params.position];
      break;
    case 'thread/undo':
      // A retry names only its operation: `[null, null, null, opId]`.
      args = [params.position ?? null, params.previewToken ?? null, params.mode ?? null, params.opId];
      break;
    case 'thread/undo/abandon':
      args = [params.opId];
      break;
    default: {
      const spec = METHOD_ARGS[method];
      args = spec ? spec.args.map((name) => params[name]) : [];
    }
  }
  return { capability, sessionId: params.threadId, args: trimTrailing(args) };
}

// ---- the validators that are not capability calls -----------------------------------------------------------------------

const PROTOCOL_ONLY_SUBMIT_KEYS = new Set(['retryTurnId', 'retryAttemptId']);

/** The desktop's own option names: the protocol calls `id` `clientSubmissionId` and adds the retry ids. */
function submitOptionsOfProtocol(options) {
  if (!options || typeof options !== 'object' || Array.isArray(options)) return options;
  return Object.fromEntries(
    Object.entries(options)
      .filter(([key]) => !PROTOCOL_ONLY_SUBMIT_KEYS.has(key))
      .map(([key, value]) => [key === 'clientSubmissionId' ? 'id' : key, value])
  );
}

const present = (value) => value !== undefined && value !== null;

function turnInput(input) {
  if (!input || typeof input !== 'object') return;
  requiredPromptContent(input.prompt);
  if (present(input.options)) requiredSubmitOptions(submitOptionsOfProtocol(input.options));
}

/** The LSP calls: the protocol names the project once at the top, the desktop's input carried it inside. */
function lspInput(params, input) {
  if (params.projectPath === undefined) return input;
  requiredLspDocumentInput({
    kind: 'open',
    version: 0,
    relPath: 'a',
    languageId: 'l',
    projectPath: params.projectPath,
  });
  return input && typeof input === 'object' && !Array.isArray(input)
    ? { projectPath: params.projectPath, ...input }
    : input;
}

/** One validator per method that is not a capability call: `(params) => void`, throwing a TypeError to refuse. */
const DIRECT = {
  'thread/start': (params) => {
    if (present(params.initialInput)) turnInput(params.initialInput);
    if (present(params.draft)) requiredNewTaskDraft(params.draft);
  },
  'turn/start': (params) => {
    if (present(params.input)) turnInput(params.input);
  },
  'turn/interrupt': (params) => {
    const options = {};
    for (const key of ['restorePrompt', 'submissionId']) if (present(params[key])) options[key] = params[key];
    requiredAbortOptions(options);
  },
  'route/set': (params) => {
    if (params.route === undefined) return;
    // The phone client sends the options of the write inside the route (packages/protocol-client setRoute); the core takes
    // them out before it checks the selection (boundary/validate/model.rs ROUTE_WRITE_OPTION_KEYS), and so does this.
    const route = params.route;
    if (route === null || typeof route !== 'object' || Array.isArray(route)) return requiredModelSelection(route);
    const selection = { ...route };
    for (const key of ['applyToCurrentSession', 'keepMainModel', 'sessionOnly', 'validateOnly']) delete selection[key];
    requiredModelSelection(selection);
  },
  'thread/continueInModel': (params) => DIRECT['route/set'](params),
  'thread/fork': (params) => {
    if (params.route !== undefined && params.route !== null) requiredModelSelection(params.route);
  },
  'model/list': (params) => {
    requiredModelCatalogOptions(params);
  },
  'thread/approval/answer': (params) => {
    if (params.result !== undefined) requiredToolApprovalDecision(params.result);
  },
  'project/update': (params) => {
    if (params.alias !== undefined) projectDisplayName(params.alias);
  },
  'thread/name/set': (params) => {
    if (params.title !== undefined) sessionDisplayName(params.title);
  },
  'search/start': (params) => {
    if (present(params.limit)) requiredFileSearchLimit(params.limit);
  },
  'thread/readState/update': (params) => {
    if (params.messageCount !== undefined) requiredSessionMessageCount(params.messageCount);
  },
  'projectFs/writeText': (params) => {
    if (params.content !== undefined) requiredTextFileContent(params.content, 'file content');
    if (params.expectedContent !== undefined) requiredTextFileContent(params.expectedContent, 'expected file content');
  },
  'projectFs/writeTextBatch': (params) => {
    if (params.files !== undefined) requiredWorkspaceTextWrites(params.files);
  },
  'projectFs/searchText': (params) => {
    if (params.options !== undefined) requiredWorkspaceSearchOptions(params.options);
  },
  'projectFs/replaceText': (params) => DIRECT['projectFs/searchText'](params),
  'lsp/document': (params) => {
    const input = lspInput(params, params.document);
    if (params.document !== undefined) requiredLspDocumentInput(input);
  },
  'lsp/request': (params) => {
    const input = lspInput(params, params.request);
    if (params.request !== undefined) requiredLspRequestInput(input);
  },
};

/** `null`: no desktop validator guarded the method. */
function typeScriptVerdict(method, rawParams) {
  const params = rawParams ?? {};
  let run;
  if (DIRECT[method]) {
    run = () => DIRECT[method](params);
  } else {
    const request = capabilityRequest(method, params);
    if (!request) return null;
    run = () => requiredDesktopCapabilityRequest(request);
  }
  try {
    run();
    return { ok: true };
  } catch (error) {
    assert.ok(
      error instanceof TypeError,
      `${method}: a validator refuses with a TypeError, not ${error?.name}: ${error?.message}`
    );
    return { ok: false, message: error.message };
  }
}

// ---- the divergences ----------------------------------------------------------------------------------------------------

/**
 * `file:method|case` -> kind. `open`: the fixture accepts what the desktop's call refused, because a protocol client has
 * no way to leave an argument out of a positional list (it sends `{}` or `null`, see clients-accepted.json) and the
 * owner's direction is that nothing a client sends today is refused. `wording`: both refuse; the desktop's argument-count
 * rule spoke before the argument's own rule, the protocol names the argument. A row the desktop accepted and the Rust
 * validator refuses is never listed.
 */
const DIVERGENCES = new Map();
function diverge(file, kind, rows) {
  for (const row of rows) DIVERGENCES.set(`${file}:${row}`, kind);
}

diverge('capability', 'open', [
  'thread/contextStatus|context status empty options',
  'thread/contextStatus|context status null options',
  'skills/skillsStatus|skills status empty options',
]);
diverge('capability', 'wording', [
  'mcp/setMcpServerEnabled|mcp enable misses its flag',
  'thread/revertTurnChanges|revert misses the revision',
  'thread/revertTurnChanges|revert without its revision',
  'thread/askSide|no params at all',
  'thread/askSide|side question without its text',
  'turn/retryFailed|retry without a key',
]);
diverge('capability_settings', 'wording', [
  'config/setAutoUpdate|absent',
  'config/setRecapEnabled|absent',
  'config/setAiSessionTitles|absent',
  'config/setCacheWarmingEnabled|absent',
  'config/setHeartbeatEnabled|absent',
  'config/setReactionsEnabled|absent',
  'config/setWebSearchEnabled|absent',
  'config/setMemoryToolsEnabled|absent',
  'voice/toggleVoice|absent',
  'mcp/setMcpServerEnabled|absent',
  'channel/setScheduleEnabled|absent',
  'channel/setWebhookEnabled|absent',
  'config/setHeartbeatInterval|absent',
  'instructions/setInstructionFiles|absent',
  'config/setDeveloperOption|id absent',
  'config/setNetworkProxy|patch absent',
  'media/createMediaBoard|name absent',
  'media/renameMediaBoard|id absent',
  'media/setMediaAssetBoard|ids absent',
  'media/setMediaAssetBoard|ids 10001',
  'media/setMediaAssetBoard|board absent',
  'localProvider/cancelLocalProviderInstallation|absent',
  'localProvider/setLocalProviderContext|tokens absent',
  'localProvider/getLocalProviderModelDetails|absent',
  'localProvider/startLocalProviderModelMaintenance|model first',
  'localProvider/deleteLocalProviderModel|absent',
  'account/authenticateProvider|absent',
  'account/saveProviderApiKey|no secret',
  'account/saveProviderApiKey|adc without secret field',
  'account/checkCustomProviderKeyEnv|absent',
  'account/removeCustomProvider|absent',
  'account/saveCustomProviderKey|id absent',
  'account/saveOpenAIUsageSessionKey|absent',
]);
diverge('capability_settings', 'open', ['media/setMediaAssetBoard|ids 10000']);
diverge('custom_provider', 'open', [
  'account/saveCustomProvider|empty input placeholder',
  'account/saveCustomProviderKey|key client provider id',
  'config/setModelPreferences|prefs placeholder object',
]);
diverge('custom_provider', 'wording', [
  'account/saveCustomProvider|modelWires proto id',
  'account/saveCustomProvider|override id __proto__',
  'account/saveCustomProvider|override id prototype',
  'config/setModelPreferences|prefs changes 5001',
]);
diverge('model', 'open', [
  'route/set|empty route (phone and desktop route/set)',
  'route/set|128 astral characters are 256 units',
  'model/list|providerId belongs to the typed decode',
  'thread/approval/answer|empty result',
  'route/set|contextPercent 5 (the runtime snaps it to a 10% step from 10 to 100, as the phone sent it)',
  'route/set|contextPercent 9 (the runtime snaps it to a 10% step from 10 to 100, as the phone sent it)',
  'route/set|contextPercent 15 (the runtime snaps it to a 10% step from 10 to 100, as the phone sent it)',
  'route/set|contextPercent 110 (the runtime snaps it to a 10% step from 10 to 100, as the phone sent it)',
  'route/set|contextPercent 0 (the runtime snaps it to a 10% step from 10 to 100, as the phone sent it)',
]);
diverge('model', 'wording', ['route/set|model null', 'route/set|model too long']);
diverge('prompt', 'wording', ['turn/start|text null only', 'thread/start|worktree newWorktree beside a mode']);
diverge('prompt', 'open', [
  'turn/start|stored text part',
  'turn/start|image stored by reference',
  'turn/start|file text type kept open',
  'turn/start|file stored by reference',
  'turn/start|options nulls',
]);
diverge('workspace_names', 'open', [
  'project/update|alias placeholder',
  'projectFs/writeTextBatch|placeholder',
  'projectFs/searchText|placeholder',
  'projectFs/replaceText|placeholder',
  'lsp/document|placeholder',
  'lsp/request|placeholder',
]);
diverge('worktree_import', 'open', [
  'project/inspectProjectBranch|empty object passes',
  'project/manageProjectBranch|empty object passes',
  'thread/selectBranch|empty object passes',
  'project/getProjectBranchMenu|empty object passes',
  'project/selectProjectBranch|empty object passes',
  'project/mergeProjectBranch|empty object passes',
  'thread/mergeWorkspace|empty object passes',
  'project/removeWorktree|null argument is no argument',
  'project/removeWorktree|options are not checked here',
  'config/setWorktreeSettings|empty object passes',
  'project/deleteWorktree|empty object passes',
  'project/pruneWorktrees|null argument is no argument',
  'project/previewWorktreeCleanup|null argument is no argument',
  'import/listImportableConversations|empty object passes',
  'import/getConversationImportJobs|null argument is no argument',
  'import/registerConversationImportFile|empty object passes',
  'import/startConversationImport|empty object passes',
  'import/cancelConversationImport|empty object passes',
]);
const FILES = [
  'capability',
  'capability_settings',
  'custom_provider',
  'model',
  'prompt',
  'workspace_names',
  'worktree_import',
];

function expectedVerdict(row) {
  if (row.expected === null || row.expected === undefined) return { ok: true };
  return { ok: false, message: row.expected.expected ?? row.expected };
}

const same = (a, b) => a.ok === b.ok && a.message === b.message;

function divergenceOf(ts, rust) {
  if (!ts.ok && rust.ok) return 'open';
  if (!ts.ok && !rust.ok) return 'wording';
  return 'rust-narrower';
}

for (const file of FILES) {
  test(`${file}: every fixture row has the same verdict from the desktop's validator`, () => {
    const rows = fixture(`${file}.json`);
    assert.ok(rows.length > 0);
    const unexplained = [];
    const seen = new Set();
    let covered = 0;
    for (const row of rows) {
      const ts = typeScriptVerdict(row.method, row.params);
      if (ts === null) continue;
      covered += 1;
      const rust = expectedVerdict(row);
      if (same(ts, rust)) continue;
      const key = `${file}:${row.method}|${row.case}`;
      seen.add(key);
      const kind = divergenceOf(ts, rust);
      if (DIVERGENCES.get(key) !== kind) {
        unexplained.push(`${key} [${kind}] desktop=${JSON.stringify(ts)} fixture=${JSON.stringify(rust)}`);
      }
    }
    assert.ok(covered > 0, `${file}: no row reached a desktop validator`);
    assert.deepEqual(unexplained, []);
    const stale = [...DIVERGENCES.keys()].filter((key) => key.startsWith(`${file}:`) && !seen.has(key));
    assert.deepEqual(stale, [], 'a listed divergence no longer diverges: delete it');
  });
}

/** Client inputs the desktop's positional validators refused and the Rust validators accept (`open` divergences). */
const CLIENT_REFUSALS = new Set([
  'desktop lsp/document: LSP document kind is invalid.',
  'desktop lsp/request: LSP method must be a string.',
  'desktop project/update: alias must be a string.',
  'desktop projectFs/replaceText: search query must be a string.',
  'desktop projectFs/searchText: search query must be a string.',
  'desktop projectFs/writeTextBatch: Workspace edit files are invalid.',
  'desktop route/set: selection.provider must be a string.',
  'desktop thread/approval/answer: decision is invalid.',
  'desktop thread/backgroundTerminals/release: capability releaseShellJob received an invalid number of arguments.',
  'desktop turn/start: goal command is invalid.',
  'desktop turn/start: prompt text part is invalid.',
  'phone diagnostics/runDoctor (every optional field): capability runDoctor received an invalid number of arguments.',
  'phone lsp/document: LSP document kind is invalid.',
  'phone lsp/request: LSP method must be a string.',
  'phone project/update: alias must be a string.',
  'phone projectFs/replaceText: search query must be a string.',
  'phone projectFs/searchText: search query must be a string.',
  'phone projectFs/writeTextBatch: Workspace edit files are invalid.',
  'phone route/set: selection.provider must be a string.',
  'phone thread/approval/answer: decision is invalid.',
  'phone thread/backgroundTerminals/release: capability releaseShellJob received an invalid number of arguments.',
  'phone thread/clear: capability clear received an invalid number of arguments.',
  'phone thread/continueInModel: selection.contextPercent must be a 10-point percentage from 10 to 100.',
  'phone thread/fork: selection.contextPercent must be a 10-point percentage from 10 to 100.',
  'phone turn/start: file type is unsupported.',
  'protocol-client account/discoverCustomProviderModels: custom provider name must be a string.',
  'protocol-client account/saveCustomProvider: custom provider name must be a string.',
  'protocol-client account/testCustomProvider: custom provider name must be a string.',
  'protocol-client agent/saveAgentDefinition: capability saveAgentDefinition received an invalid number of arguments.',
  'protocol-client agent/setAgentConnectorEnabled: capability setAgentConnectorEnabled received an invalid number of arguments.',
  'protocol-client agent/setAgentConnectorToolPermission: capability setAgentConnectorToolPermission received an invalid number of arguments.',
  'protocol-client agent/setAgentConnectors: capability setAgentConnectors received an invalid number of arguments.',
  'protocol-client agent/setAgentPermission: capability setAgentPermission received an invalid number of arguments.',
  'protocol-client config/saveStarterGuideState: starter guide closed and welcomed must be booleans.',
  'protocol-client config/setModelPreferences: model preference changes are invalid.',
  'protocol-client config/setWorktreeSettings: worktree settings require at least one setting.',
  'protocol-client diagnostics/runDoctor: capability runDoctor received an invalid number of arguments.',
  'protocol-client import/cancelConversationImport: cancelConversationImport input.jobId must be a non-empty string.',
  'protocol-client import/listImportableConversations: listImportableConversations input.source must be codex, claude, or cowork.',
  'protocol-client import/registerConversationImportFile: registerConversationImportFile input.source must be codex, claude, or cowork.',
  'protocol-client import/startConversationImport: startConversationImport input.requestId must be a non-empty string.',
  'protocol-client mcp/reconnectMcp: capability reconnectMcp received an invalid number of arguments.',
  'protocol-client model/list: model catalog options are invalid.',
  'protocol-client project/deleteWorktree: deleteWorktree input.entryId must be a non-empty string.',
  'protocol-client project/getProjectBranchMenu: getProjectBranchMenu input.projectPath must be a non-empty path.',
  'protocol-client project/inspectProjectBranch: projectPath must be a non-empty path.',
  'protocol-client project/keepWorktree: keepWorktree input.entryId must be a non-empty string.',
  'protocol-client project/manageProjectBranch: projectPath must be a non-empty path.',
  'protocol-client project/mergeProjectBranch: mergeProjectBranch input.projectPath must be a non-empty path.',
  'protocol-client project/removeWorktree: capability removeWorktree received an invalid number of arguments.',
  'protocol-client project/restoreWorktree: restoreWorktree input.entryId must be a non-empty string.',
  'protocol-client project/selectProjectBranch: selectProjectBranch input.projectPath must be a non-empty path.',
  'protocol-client project/setProjectConnectorEnabled: capability setProjectConnectorEnabled received an invalid number of arguments.',
  'protocol-client skills/skillsStatus: projectPath must be a string.',
  'protocol-client thread/approval/answer: decision is invalid.',
  'protocol-client thread/backgroundTerminals/release: capability releaseShellJob received an invalid number of arguments.',
  'protocol-client thread/cancelSide: capability cancelSide received an invalid number of arguments.',
  'protocol-client thread/contextStatus: context inspection requires inspect: true.',
  'protocol-client thread/mergeWorkspace: mergeWorkspace requires confirmed: true.',
  'protocol-client thread/reapplyTurnChanges: file must be a string.',
  'protocol-client thread/revertTurnChanges: file must be a string.',
  'protocol-client thread/selectBranch: selectBranch input.branch must be a non-empty string.',
  'protocol-client thread/setEffort: capability setEffort received an invalid number of arguments.',
  'protocol-client tools/toolsStatus: capability toolsStatus received an invalid number of arguments.',
  'tui thread/start: selection.contextPercent must be a 10-point percentage from 10 to 100.',
]);

test('clients-accepted: what the TUI and the phone send passes the desktop validators too', () => {
  const rows = fixture('clients-accepted.json');
  const refused = [];
  let checked = 0;
  for (const row of rows) {
    const ts = typeScriptVerdict(row.method, row.params);
    if (ts === null) continue;
    checked += 1;
    if (!ts.ok) {
      const detail = row.client === 'phone' && row.method === 'diagnostics/runDoctor' ? ` (${row.case})` : '';
      refused.push(`${row.client} ${row.method}${detail}: ${ts.message}`);
    }
  }
  assert.ok(checked > 300, `only ${checked} client rows reached a desktop validator`);
  assert.deepEqual(
    refused.filter((line) => !CLIENT_REFUSALS.has(line)),
    []
  );
  assert.deepEqual(
    [...CLIENT_REFUSALS].filter((line) => !refused.includes(line)),
    [],
    'a listed client refusal no longer happens: delete it'
  );
});
