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
 * owner's direction is that nothing a client sends today is refused. A row the desktop accepted and the Rust validator
 * refuses is never listed. The verdict is compared, not the wording of a refusal.
 */
const OPEN = new Set();
function diverge(file, rows) {
  for (const row of rows) OPEN.add(`${file}:${row}`);
}

diverge('capability', [
  'thread/contextStatus|context status empty options',
  'thread/contextStatus|context status null options',
  'skills/skillsStatus|skills status empty options',
]);
diverge('capability_settings', ['media/setMediaAssetBoard|ids 10000']);
diverge('custom_provider', [
  'account/saveCustomProvider|empty input placeholder',
  'account/saveCustomProviderKey|key client provider id',
  'config/setModelPreferences|prefs placeholder object',
]);
diverge('model', [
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
diverge('prompt', [
  'turn/start|stored text part',
  'turn/start|image stored by reference',
  'turn/start|file text type kept open',
  'turn/start|file stored by reference',
  'turn/start|options nulls',
]);
diverge('workspace_names', [
  'project/update|alias placeholder',
  'projectFs/writeTextBatch|placeholder',
  'projectFs/searchText|placeholder',
  'projectFs/replaceText|placeholder',
  'lsp/document|placeholder',
  'lsp/request|placeholder',
]);
diverge('worktree_import', [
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
      const refusal = row.expected?.expected ?? row.expected ?? null;
      if (ts.ok === (refusal === null)) continue;
      const key = `${file}:${row.method}|${row.case}`;
      seen.add(key);
      if (ts.ok || !OPEN.has(key)) {
        unexplained.push(`${key} desktop=${JSON.stringify(ts)} fixture=${JSON.stringify(refusal)}`);
      }
    }
    assert.ok(covered > 0, `${file}: no row reached a desktop validator`);
    assert.deepEqual(unexplained, []);
    const stale = [...OPEN].filter((key) => key.startsWith(`${file}:`) && !seen.has(key));
    assert.deepEqual(stale, [], 'a listed divergence no longer diverges: delete it');
  });
}

/** Client inputs the desktop's positional validators refused and the Rust validators accept (`open` divergences). */
const CLIENT_REFUSALS = new Set([
  'desktop lsp/document|required fields',
  'desktop lsp/request|required fields',
  'desktop project/update|required fields',
  'desktop projectFs/replaceText|required fields',
  'desktop projectFs/searchText|required fields',
  'desktop projectFs/writeTextBatch|required fields',
  'desktop route/set|required fields',
  'desktop thread/approval/answer|required fields',
  'desktop thread/backgroundTerminals/release|required fields',
  'desktop turn/start|parts: stored attachments by reference',
  'desktop turn/start|submit options',
  'phone diagnostics/runDoctor|every optional field',
  'phone lsp/document|every optional field',
  'phone lsp/document|required fields',
  'phone lsp/request|every optional field',
  'phone lsp/request|required fields',
  'phone project/update|every optional field',
  'phone project/update|required fields',
  'phone projectFs/replaceText|every optional field',
  'phone projectFs/replaceText|required fields',
  'phone projectFs/searchText|every optional field',
  'phone projectFs/searchText|required fields',
  'phone projectFs/writeTextBatch|every optional field',
  'phone projectFs/writeTextBatch|required fields',
  'phone route/set|every optional field',
  'phone route/set|required fields',
  'phone thread/approval/answer|every optional field',
  'phone thread/approval/answer|required fields',
  'phone thread/backgroundTerminals/release|every optional field',
  'phone thread/backgroundTerminals/release|required fields',
  'phone thread/clear|every optional field',
  'phone thread/continueInModel|every optional field',
  'phone thread/fork|every optional field',
  'phone turn/start|parts: text, image, file',
  'protocol-client account/discoverCustomProviderModels|session action discoverCustomProviderModels',
  'protocol-client account/saveCustomProvider|session action saveCustomProvider',
  'protocol-client account/testCustomProvider|session action testCustomProvider',
  'protocol-client agent/saveAgentDefinition|session action saveAgentDefinition',
  'protocol-client agent/setAgentConnectorEnabled|session action setAgentConnectorEnabled',
  'protocol-client agent/setAgentConnectorToolPermission|session action setAgentConnectorToolPermission',
  'protocol-client agent/setAgentConnectors|session action setAgentConnectors',
  'protocol-client agent/setAgentPermission|session action setAgentPermission',
  'protocol-client config/saveStarterGuideState|session action saveStarterGuideState',
  'protocol-client config/setModelPreferences|session action setModelPreferences',
  'protocol-client config/setWorktreeSettings|session action setWorktreeSettings',
  'protocol-client diagnostics/runDoctor|session action runDoctor',
  'protocol-client import/cancelConversationImport|session action cancelConversationImport',
  'protocol-client import/listImportableConversations|session action listImportableConversations',
  'protocol-client import/registerConversationImportFile|session action registerConversationImportFile',
  'protocol-client import/startConversationImport|session action startConversationImport',
  'protocol-client mcp/reconnectMcp|session action reconnectMcp',
  'protocol-client model/list|session action listProviderModels',
  'protocol-client project/deleteWorktree|session action deleteWorktree',
  'protocol-client project/getProjectBranchMenu|session action getProjectBranchMenu',
  'protocol-client project/inspectProjectBranch|session action inspectProjectBranch',
  'protocol-client project/keepWorktree|session action keepWorktree',
  'protocol-client project/manageProjectBranch|session action manageProjectBranch',
  'protocol-client project/mergeProjectBranch|session action mergeProjectBranch',
  'protocol-client project/removeWorktree|session action removeWorktree',
  'protocol-client project/restoreWorktree|session action restoreWorktree',
  'protocol-client project/selectProjectBranch|session action selectProjectBranch',
  'protocol-client project/setProjectConnectorEnabled|session action setProjectConnectorEnabled',
  'protocol-client skills/skillsStatus|session action skillsStatus',
  'protocol-client thread/approval/answer|required fields',
  'protocol-client thread/backgroundTerminals/release|session action releaseShellJob',
  'protocol-client thread/cancelSide|session action cancelSide',
  'protocol-client thread/contextStatus|session action contextStatus',
  'protocol-client thread/mergeWorkspace|session action mergeWorkspace',
  'protocol-client thread/reapplyTurnChanges|session action reapplyTurnChanges',
  'protocol-client thread/revertTurnChanges|session action revertTurnChanges',
  'protocol-client thread/selectBranch|session action selectBranch',
  'protocol-client thread/setEffort|session action setEffort',
  'protocol-client tools/toolsStatus|session action toolsStatus',
  'tui thread/start|every optional field',
]);

test('clients-accepted: what the TUI and the phone send passes the desktop validators too', () => {
  const rows = fixture('clients-accepted.json');
  const refused = new Map();
  let checked = 0;
  for (const row of rows) {
    const ts = typeScriptVerdict(row.method, row.params);
    if (ts === null) continue;
    checked += 1;
    if (!ts.ok) {
      const key = `${row.client} ${row.method}|${row.case}`;
      refused.set(key, `${key}: ${ts.message}`);
    }
  }
  assert.ok(checked > 300, `only ${checked} client rows reached a desktop validator`);
  assert.deepEqual(
    [...refused].filter(([key]) => !CLIENT_REFUSALS.has(key)).map(([, line]) => line),
    []
  );
  assert.deepEqual(
    [...CLIENT_REFUSALS].filter((key) => !refused.has(key)),
    [],
    'a listed client refusal no longer happens: delete it'
  );
});
