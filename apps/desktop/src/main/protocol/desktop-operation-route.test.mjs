// The renderer's desktop operations as core requests (desktop-operation-route.ts): the exact op and params each
// converted operation sends, the operations that never leave the process, and the lane. Expectations are written from
// the Rust params structs (`mixdog-app-protocol-params` `v2/params.rs`) and the spec map (`operations_map.json`), not from the router.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import { BROWSER_PERMISSION_KINDS } from '../../shared/browser-permission-policy.ts';

import {
  ROUTED_DESKTOP_OPERATIONS,
  UNROUTED_DESKTOP_OPERATIONS,
  createOperationLane,
  routeDesktopOperation,
} from './desktop-operation-route.ts';

const schemaDir = new URL('../../../../../native/core/crates/mixdog-app-protocol/schema/', import.meta.url);
const json = (name) => JSON.parse(readFileSync(new URL(name, schemaDir), 'utf8'));
const operations = json('operations_map.json').inventory.filter((row) => row.list === 'operations');
const clientMethods = json('client_methods.json');
const paramsSchema = (method) => clientMethods.definitions[clientMethods.methods[method].params.$ref.split('/').pop()];

const R = '/repo';
const U = '/user-data';
const FILES = [{ relPath: 'a.txt', content: 'x', expectedContent: 'w' }];
const POLICY = {
  defaults: Object.fromEntries(BROWSER_PERMISSION_KINDS.map((kind) => [kind, 'ask'])),
  sites: [{ origin: 'https://a.example', permission: 'geolocation', setting: 'allow' }],
};

// [operation, positional args, method, params]
const CASES = [
  ['gitAbortOperation', [R], 'git/abortOperation', { cwd: R }],
  ['gitAmend', [R, 'm'], 'git/amend', { cwd: R, message: 'm' }],
  ['gitAmend', [R, 'm', ['a.txt']], 'git/amend', { cwd: R, message: 'm', paths: ['a.txt'] }],
  [
    'gitAmend',
    [R, 'm', ['a.txt'], 'deadbeef'],
    'git/amend',
    { cwd: R, message: 'm', paths: ['a.txt'], expectedHead: 'deadbeef' },
  ],
  ['gitAmend', [R], 'git/amend', { cwd: R }],
  ['gitApplyPatch', [R, 'a.txt', 'P', true], 'git/applyPatch', { cwd: R, path: 'a.txt', patch: 'P', reverse: true }],
  ['gitBranches', [R], 'git/branches', { cwd: R }],
  ['gitCherryPickCommit', [R, 'abc'], 'git/cherryPickCommit', { cwd: R, value: 'abc' }],
  ['gitCommit', [R, 'm'], 'git/commit', { cwd: R, message: 'm' }],
  ['gitCommitPaths', [R, 'm', ['a', 'b']], 'git/commitPaths', { cwd: R, input: { message: 'm', paths: ['a', 'b'] } }],
  ['gitContinue', [R], 'git/continue', { cwd: R }],
  ['gitCreateTag', [R, 'v1', 'abc'], 'git/createTag', { cwd: R, value: 'v1', at: 'abc' }],
  ['gitDeleteBranch', [R, 'topic'], 'git/deleteBranch', { cwd: R, input: { branch: 'topic' } }],
  ['gitDeleteTag', [R, 'v1'], 'git/deleteTag', { cwd: R, value: 'v1' }],
  [
    'gitDiff',
    [R, 'a', true, true, false],
    'git/diff',
    { cwd: R, path: 'a', staged: true, worktreeOnly: true, untracked: false },
  ],
  ['gitFetch', [R], 'git/fetch', { cwd: R }],
  ['gitIgnore', [R, 'a', 'folder'], 'git/ignore', { cwd: R, path: 'a', scope: 'folder' }],
  ['gitLog', [R, 'q', 5, 40], 'git/log', { cwd: R, query: 'q', skip: 5, limit: 40 }],
  ['gitPull', [R], 'git/pull', { cwd: R }],
  ['gitPush', [R], 'git/push', { cwd: R }],
  ['gitRenameBranch', [R, 'old', 'new'], 'git/renameBranch', { cwd: R, input: { branch: 'old', nextBranch: 'new' } }],
  [
    'gitResetToCommit',
    [R, 'abc', 'hard', true],
    'git/resetToCommit',
    { cwd: R, value: 'abc', mode: 'hard', confirmedDirty: true },
  ],
  ['gitRevertCommit', [R, 'abc'], 'git/revertCommit', { cwd: R, value: 'abc' }],
  [
    'gitRevertFile',
    [R, 'a', false, 'worktree'],
    'git/revertFile',
    { cwd: R, path: 'a', untracked: false, mode: 'worktree' },
  ],
  ['gitReview', [R, 'worktree'], 'review/diff/get', { scope: 'repo', cwd: R, source: 'worktree' }],
  ['gitReview', [R], 'review/diff/get', { scope: 'repo', cwd: R }],
  [
    'gitReviewDiff',
    [R, 'a', true, 'branch'],
    'review/diff/get',
    { scope: 'repo', cwd: R, path: 'a', untracked: true, source: 'branch', patch: true },
  ],
  [
    'gitReviewDiffs',
    [R, [{ path: 'a', untracked: false }], 'branch'],
    'review/diff/get',
    { scope: 'repo', cwd: R, files: [{ path: 'a', untracked: false }], source: 'branch', patch: true },
  ],
  ['gitShow', [R, 'abc'], 'git/show', { cwd: R, hash: 'abc' }],
  ['gitShowDiff', [R, 'abc', 'a'], 'git/showDiff', { cwd: R, hash: 'abc', path: 'a' }],
  ['gitShowFile', [R, 'abc', 'a'], 'git/showFile', { cwd: R, rev: 'abc', path: 'a' }],
  [
    'gitRequestContext',
    [R, { paths: ['a'], base: 'main' }],
    'git/requestContext',
    { cwd: R, input: { paths: ['a'], base: 'main' } },
  ],
  ['gitStage', [R, ['a']], 'git/stage', { cwd: R, paths: ['a'] }],
  ['gitStash', [R, 'wip'], 'git/stash', { cwd: R, message: 'wip' }],
  ['gitStashApply', [R, 'stash@{0}'], 'git/stashApply', { cwd: R, ref: 'stash@{0}' }],
  ['gitStashDrop', [R, 'stash@{0}'], 'git/stashDrop', { cwd: R, ref: 'stash@{0}' }],
  ['gitStashList', [R], 'git/stashList', { cwd: R }],
  ['gitStashPop', [R], 'git/stashPop', { cwd: R }],
  ['gitStatus', [R], 'git/status', { cwd: R }],
  ['gitStatus', [R, { skipLineStats: true }], 'git/status', { cwd: R, skipLineStats: true }],
  ['gitStatus', [R, { reuseLineStats: true }], 'git/status', { cwd: R, reuseLineStats: true }],
  ['gitStatus', [R, { reuseLineStats: false, skipLineStats: false }], 'git/status', { cwd: R }],
  ['gitSync', [R], 'git/sync', { cwd: R }],
  ['gitUndoLastCommit', [R], 'git/undoLastCommit', { cwd: R }],
  ['gitUndoLastCommit', [R, 'deadbeef'], 'git/undoLastCommit', { cwd: R, expectedHead: 'deadbeef' }],
  ['gitUnstage', [R, ['a']], 'git/unstage', { cwd: R, paths: ['a'] }],
  ['gitCliStatus', [true], 'git/cliStatus', { refresh: true }],
  ['gitCliStatus', [], 'git/cliStatus', {}],
  ['gitGlobalConfig', [], 'git/globalConfig/read', {}],
  ['installGitCli', [], 'git/cli/install', {}],
  ['setGitGlobalConfig', ['user.name', 'Ann'], 'git/globalConfig/write', { key: 'user.name', value: 'Ann' }],

  ['ghPrCheckout', [R, 7], 'github/pr/checkout', { cwd: R, value: 7 }],
  ['ghPrCreate', [R, { title: 't' }], 'github/pr/create', { cwd: R, value: { title: 't' } }],
  ['ghPrDefaultBranch', [R], 'github/pr/defaultBranch', { cwd: R }],
  ['ghPrDiff', [R, 7], 'github/pr/diff', { cwd: R, value: 7 }],
  ['ghPrList', [R], 'github/pr/list', { cwd: R }],
  ['ghPrMerge', [R, 7, 'squash'], 'github/pr/merge', { cwd: R, value: 7, method: 'squash' }],
  ['ghPrView', [R, 7], 'github/pr/view', { cwd: R, value: 7 }],
  ['cancelGithubCliLogin', ['f1'], 'github/login/cancel', { flowId: 'f1' }],
  ['githubCliAccount', [], 'github/account', {}],
  ['githubCliLoginStart', [], 'github/login/start', {}],
  ['githubCliLoginStatus', ['f1'], 'github/login/status', { flowId: 'f1' }],
  ['githubCliLoginOpenBrowser', ['f1'], 'github/login/openBrowser', { flowId: 'f1' }],
  ['githubCliLogout', [], 'github/logout', {}],
  ['githubCliStatus', [true], 'github/status', { refresh: true }],
  ['installGithubCli', [], 'github/install', {}],
  ['githubStarStatus', [], 'github/starStatus', {}],
  ['starGithub', [], 'github/star', {}],

  ['libreOfficeStatus', [true], 'document/libreOfficeStatus', { refresh: true }],
  ['documentPreviewIn', [R, 'a.docx'], 'document/preview', { root: R, rel: 'a.docx' }],
  [
    'documentPreviewPagesIn',
    [R, 'a.docx', { pages: [1] }],
    'document/previewPages',
    { root: R, rel: 'a.docx', options: { pages: [1] } },
  ],
  ['installLibreOffice', [], 'document/installLibreOffice', {}],

  ['deleteEditorBackup', [U, '/p/a.txt'], 'projectFs/backup/delete', { sourcePath: '/p/a.txt' }],
  ['readEditorBackup', [U, '/p/a.txt'], 'projectFs/backup/read', { sourcePath: '/p/a.txt' }],
  [
    'writeEditorBackup',
    [U, '/p/a.txt', 'c', 'e'],
    'projectFs/backup/write',
    { sourcePath: '/p/a.txt', content: 'c', expectedContent: 'e' },
  ],
  ['readLocalFileAbs', ['/x/a.png'], 'projectFs/readLocal', { path: '/x/a.png' }],
  ['statLocalEntryAbs', ['/x/a.png'], 'projectFs/statLocal', { paths: ['/x/a.png'] }],
  ['readProjectTextFileIn', [R, 'a'], 'projectFs/readText', { root: R, rel: 'a' }],
  ['readProjectTextFileAuthorized', [R, 'a'], 'projectFs/readText', { root: R, rel: 'a' }],
  [
    'writeProjectTextFileIn',
    [R, 'a', 'c', 'e', 'utf8'],
    'projectFs/writeText',
    { root: R, rel: 'a', content: 'c', expectedContent: 'e', encoding: 'utf8' },
  ],
  [
    'writeProjectTextFileAuthorized',
    [R, 'a', 'c', 'e', undefined],
    'projectFs/writeText',
    { root: R, rel: 'a', content: 'c', expectedContent: 'e' },
  ],
  ['writeProjectTextFilesIn', [R, FILES], 'projectFs/writeTextBatch', { root: R, files: FILES }],
  ['writeProjectTextFilesAuthorized', [R, FILES], 'projectFs/writeTextBatch', { root: R, files: FILES }],
  [
    'readScopedEditorSettings',
    [U, R, 'a.md', '/w.code-workspace'],
    'projectFs/readEditorSettings',
    { root: R, rel: 'a.md', workspaceFile: '/w.code-workspace' },
  ],
  ['readWorkspaceFile', ['/w.code-workspace'], 'projectFs/workspaceFile/read', { workspaceFile: '/w.code-workspace' }],
  [
    'writeWorkspaceFile',
    ['/w.code-workspace', [{ path: R }]],
    'projectFs/workspaceFile/write',
    { workspaceFile: '/w.code-workspace', folders: [{ path: R }] },
  ],
  ['searchWorkspaceTextIn', [R, { query: 'q' }], 'projectFs/searchText', { root: R, options: { query: 'q' } }],
  ['statProjectFileIn', [R, 'a'], 'projectFs/stat', { root: R, rel: 'a' }],
  ['listHostDirectories', ['/x'], 'projectFs/browseDirs', { path: '/x' }],
  ['listServerDirectories', ['/x', true], 'projectFs/browseDirs', { path: '/x', includeHidden: true }],

  [
    'writeMarkdownDefaultView',
    [U, 'preview'],
    'config/value/write',
    { path: 'desktop.editor.markdownDefaultView', value: 'preview', announce: 'desktop' },
  ],
  [
    'writeReplyStyle',
    ['full'],
    'config/value/write',
    { path: 'desktop.replyStyle', value: 'full', announce: 'desktop' },
  ],
  [
    'writeClaudeThinking',
    ['notes'],
    'config/value/write',
    { path: 'desktop.claudeThinking', value: 'notes', announce: 'desktop' },
  ],
  [
    'updateActivityRailPins',
    [['a'], true],
    'config/value/write',
    { path: 'desktop.activityRailPins', value: ['a'], mode: 'initializeIfMissing' },
  ],
  ['updateActivityRailPins', [['a']], 'config/value/write', { path: 'desktop.activityRailPins', value: ['a'] }],
  [
    'updateSetting',
    ['reduceMotion', true],
    'config/value/write',
    { path: 'desktop.reduceMotion', value: true, announce: 'desktop' },
  ],
  [
    'updateSetting',
    ['autoClear', false],
    'config/value/write',
    { path: 'agent.autoClear.enabled', value: false, announce: 'desktop' },
  ],
  [
    'updateSetting',
    ['autoCompact', true],
    'config/value/write',
    { path: 'agent.compaction.auto', value: true, announce: 'desktop' },
  ],
  [
    'updateSetting',
    ['computerControl', true],
    'config/value/write',
    { path: 'desktop.computerControl', value: true, announce: 'desktop' },
  ],
  [
    'updateSetting',
    ['sessionAutoDeleteCheckpoints', false],
    'config/value/write',
    { path: 'desktop.sessionAutoDeleteCheckpoints', value: false, announce: 'desktop' },
  ],
  [
    'updateNotificationVolume',
    [0.5],
    'config/value/write',
    { path: 'desktop.notificationVolume', value: 0.5, announce: 'desktop' },
  ],
  [
    'updateBotHandoffLimit',
    [7],
    'config/value/write',
    { path: 'desktop.botHandoffLimit', value: 7, announce: 'desktop' },
  ],
  [
    'updateBrowserPermissions',
    [POLICY],
    'config/value/write',
    { path: 'desktop.browserPermissions', value: POLICY, announce: 'desktop' },
  ],
  [
    'updateSessionRetention',
    ['sessionAutoDeleteDays', 30],
    'config/value/write',
    { path: 'desktop.sessionAutoDeleteDays', value: 30, announce: 'desktop' },
  ],
  ['updateZoom', [1], 'config/value/write', { path: 'desktop.zoom', value: 1 }],
  ['sendTestNotification', ['dev1'], 'notify/test', { target: 'dev1' }],

  ['termEnsure', ['t1', R, 'bash'], 'terminal/ensure', { tabId: 't1', options: { cwd: R, profile: 'bash' } }],
  ['termAttach', ['t1'], 'terminal/attach', { tabId: 't1' }],
  ['termProfiles', [], 'terminal/profiles', {}],
  ['termFocus', ['t1', true, 'client'], 'terminal/focus', { tabId: 't1', focused: true }],
  ['termFocus', ['t1', false, 'client'], 'terminal/focus', { tabId: 't1', focused: false }],
  ['termPause', ['t1'], 'terminal/pause', { tabId: 't1' }],
  ['termResume', ['t1'], 'terminal/resume', { tabId: 't1' }],
  ['termDispose', ['t1'], 'terminal/dispose', { tabId: 't1' }],

  ['remoteAccessSetEnabled', [true], 'remoteAccess/setEnabled', { enabled: true }],
  ['remoteAccessSetName', ['PC'], 'remoteAccess/setName', { name: 'PC' }],
  ['remoteAccessSetClientAlias', ['c1', 'Phone'], 'remoteAccess/setClientAlias', { clientId: 'c1', alias: 'Phone' }],
  ['remoteAccessRotate', [], 'remoteAccess/rotate', {}],
  ['remoteAccessRevokeClient', ['c1'], 'remoteAccess/revokeClient', { clientId: 'c1' }],
  [
    'remoteAccessSettleOwedControllerKeys',
    ['c1', ['k']],
    'remoteAccess/settleOwedControllerKeys',
    { input: ['c1', ['k']] },
  ],

  ['browserRemoteTabs', [[{ id: 1 }]], 'host/state/set', { key: 'browserTabs', value: [{ id: 1 }] }],
  ['browserRemoteImportProgress', [{ done: 1 }], 'host/state/set', { key: 'browserImport', value: { done: 1 } }],
  ['visualizeRemotePublish', [{ sessionId: 's' }], 'host/state/set', { key: 'visualize', value: { sessionId: 's' } }],

  [
    'serverUploadChunk',
    ['tr1', 4096, 'AAAA'],
    'transfer/writeChunk',
    { transferId: 'tr1', offset: 4096, bytesB64: 'AAAA' },
  ],
  ['serverUploadCommit', ['tr1'], 'transfer/commit', { transferId: 'tr1' }],
  ['serverUploadAbort', ['tr1'], 'transfer/abort', { transferId: 'tr1' }],
  [
    'serverDownloadBegin',
    ['s1', '/dl', '/srv/p', 'a.bin'],
    'transfer/serverDownload/begin',
    { serverId: 's1', downloadsDir: '/dl', root: '/srv/p', rel: 'a.bin' },
  ],
  ['serverDownloadStep', ['d1'], 'transfer/serverDownload/step', { downloadId: 'd1' }],
  ['serverDownloadFinish', ['d1'], 'transfer/serverDownload/finish', { downloadId: 'd1' }],
  ['serverDownloadAbort', ['d1'], 'transfer/serverDownload/abort', { downloadId: 'd1' }],
  ['serverDownloadCheck', ['/dl/a.bin'], 'transfer/serverDownload/check', { path: '/dl/a.bin' }],
  ['serverTrashInfo', ['/srv/p'], 'transfer/trash/info', { path: '/srv/p' }],

  // the operations whose Rust params carry what Node used (desktop-ops-gaps)
  ['githubRequest', [R, { action: 'repo' }], 'github/request', { cwd: R, input: { action: 'repo' } }],
  [
    'replaceWorkspaceTextIn',
    [R, { query: 'a' }, 'b', ['x.txt']],
    'projectFs/replaceText',
    { root: R, options: { query: 'a' }, replacement: 'b', relPaths: ['x.txt'] },
  ],
  [
    'replaceWorkspaceTextIn',
    [R, { query: 'a' }, 'b', undefined],
    'projectFs/replaceText',
    { root: R, options: { query: 'a' }, replacement: 'b' },
  ],
  ['projectRecoveryIn', [R, { action: 'list' }], 'projectFs/recovery', { root: R, action: 'list' }],
  [
    'projectRecoveryIn',
    [R, { action: 'inspect', id: 'i1' }],
    'projectFs/recovery',
    { root: R, action: 'inspect', id: 'i1' },
  ],
  [
    'projectRecoveryIn',
    [R, { action: 'restore', id: 'i1', revision: 'r1' }],
    'projectFs/recovery',
    { root: R, action: 'restore', id: 'i1', revision: 'r1' },
  ],
  [
    'lspDocument',
    ['/proj', R, { kind: 'open', relPath: 'a.ts' }],
    'lsp/document',
    { projectPath: '/proj', root: R, document: { kind: 'open', relPath: 'a.ts' } },
  ],
  [
    'lspRequest',
    ['/proj', R, 'a.ts', 'typescript', 'textDocument/hover', { position: { line: 0, character: 1 } }],
    'lsp/request',
    {
      projectPath: '/proj',
      root: R,
      request: {
        relPath: 'a.ts',
        languageId: 'typescript',
        method: 'textDocument/hover',
        params: { position: { line: 0, character: 1 } },
      },
    },
  ],
  ['remoteAccessResolveClaim', ['c1', true], 'remoteAccess/resolveClaim', { claimId: 'c1', approve: true }],
  ['remoteAccessResolveClaim', ['c1', 'yes'], 'remoteAccess/resolveClaim', { claimId: 'c1', approve: false }],
  ['remoteAccessPairCode', ['renew'], 'remoteAccess/pairCode', { action: 'renew' }],
  ['remoteAccessPairCode', ['release'], 'remoteAccess/pairCode', { action: 'release' }],
  ['remoteAccessPairCode', ['other'], 'remoteAccess/pairCode', { action: 'ensure' }],
  ['serverUploadBegin', ['a.txt', 10, 'draft1'], 'transfer/beginWrite', { name: 'a.txt', size: 10, scope: 'draft1' }],
  [
    'serverFileReadRange',
    ['/srv/p', 'a.bin', 4096, 65536],
    'transfer/readRange',
    { root: '/srv/p', rel: 'a.bin', offset: 4096, length: 65536 },
  ],
  ['serverTrashEntry', ['/srv/p', 'a', true], 'transfer/trash/entry', { path: '/srv/p', rel: 'a', permanent: true }],
  ['serverTrashEntry', ['/srv/p', 'a', 'yes'], 'transfer/trash/entry', { path: '/srv/p', rel: 'a', permanent: false }],
  [
    'setNotificationPreferences',
    ['pc', true, 'dev1', { events: { error: false } }, 'mergePatchBots'],
    'config/value/write',
    { path: 'notifications.devices.dev1', value: { events: { error: false } }, mode: 'mergePatchBots' },
  ],
  [
    'setNotificationPreferences',
    ['pc', true, 'dev1', { scope: 'off' }],
    'config/value/write',
    { path: 'notifications.devices.dev1', value: { scope: 'off' }, mode: 'mergePatch' },
  ],
  [
    'setConversationNotification',
    [
      { kind: 'session', id: 's1' },
      { mode: 'muted', until: null },
    ],
    'config/value/write',
    {
      path: 'notifications.overrides',
      value: { target: { kind: 'session', id: 's1' }, setting: { mode: 'muted', until: null } },
      mode: 'setConversation',
    },
  ],
  // ipc-computer.ts's PC access row.
  ['pcAccessReadiness', [], 'pcAccess/readiness', {}],
  ['pcAccessApprove', [], 'pcAccess/approve', {}],
];

/** [operation, args, params]: the desktop announcements, the core methods the lane calls for them (no host display preferences here). */
const ANNOUNCEMENTS = [
  ['notifySettingsChanged', ['git'], { scope: 'git' }],
  ['notifyProviderModelsChanged', ['win-1'], { origin: 'win-1' }],
];

/** The operations of the grant, standalone-folder, local-page and terminal-resume routes: not rows of the spec map yet. */
const ROOTED = [
  [
    'termAttach',
    ['t1', { epoch: 'e1', seq: 7 }],
    'terminal/attach',
    { tabId: 't1', resumeFrom: { epoch: 'e1', seq: 7 } },
  ],
  ['grantDescribe', [['/a', '/b']], 'projectFs/grant/describe', { paths: ['/a', '/b'], mint: true }],
  ['grantDescribe', [['/a'], false], 'projectFs/grant/describe', { paths: ['/a'], mint: false }],
  ['grantDescribe', [['/a'], true], 'projectFs/grant/describe', { paths: ['/a'], mint: true }],
  [
    'grantRedeem',
    ['tok', '/p', 'a.txt'],
    'projectFs/grant/redeem',
    { accessToken: 'tok', projectPath: '/p', relPath: 'a.txt' },
  ],
  ['standaloneRoot', ['/folder'], 'project/directory', { path: '/folder', standalone: true }],
  ['listProjectDirIn', [R, 'src'], 'projectFs/listDir', { root: R, rel: 'src' }],
  [
    'createProjectEntryIn',
    [R, 'src', 'n.txt', false],
    'projectFs/create',
    { root: R, relDir: 'src', name: 'n.txt', directory: false },
  ],
  ['renameProjectEntryIn', [R, 'a', 'b'], 'projectFs/rename', { root: R, rel: 'a', newName: 'b' }],
  ['moveProjectEntryIn', [R, 'a', 'd'], 'projectFs/move', { root: R, rel: 'a', targetDirRel: 'd' }],
  ['copyProjectEntryIn', [R, 'a', 'd'], 'projectFs/copy', { root: R, rel: 'a', targetDirRel: 'd' }],
  ['trashProjectEntryIn', [R, 'a'], 'projectFs/trash', { root: R, rel: 'a', viaHost: true }],
  ['projectEntryPathIn', [R, 'a'], 'projectFs/entryPath', { root: R, rel: 'a' }],
  [
    'localPageUrlIn',
    [R, 'p.html', 'tok', 'owner1'],
    'projectFs/localPageUrl',
    { root: R, rel: 'p.html', accessToken: 'tok', ownerId: 'owner1' },
  ],
  ['localPageUrlIn', [R, 'p.html'], 'projectFs/localPageUrl', { root: R, rel: 'p.html' }],
  ['localPageRevokeOwner', ['owner1'], 'projectFs/localPage/revokeOwner', { ownerId: 'owner1' }],
  ['localPageOrigin', [], 'projectFs/localPage/origin', {}],
  [
    'localPageVirtualIn',
    [[{ path: 'index.html', text: '<p>', type: 'text/html' }], 'owner1'],
    'projectFs/localPage/virtual',
    { files: [{ path: 'index.html', text: '<p>', type: 'text/html' }], ownerId: 'owner1' },
  ],
  [
    'localPageAssetType',
    [R, `${R}/a.css`, R],
    'projectFs/localPage/assetType',
    { root: R, file: `${R}/a.css`, dataRoot: R },
  ],
];
const ROOTED_NAMES = new Set(ROOTED.map(([name]) => name).filter((name) => name !== 'termAttach'));

for (const [name, args, method, params] of ROOTED) {
  test(`${name}(${args.length} args) is ${method} with its named params`, () => {
    assert.deepEqual(routeDesktopOperation(name, args), { method, params });
    assert.equal('opId' in params, false);
  });
}

test('the rooted operations answer the core reply, the path of an entry, or null', async () => {
  const listing = [{ name: 'a' }];
  const { lane } = laneWith({
    'projectFs/listDir': listing,
    'projectFs/entryPath': { path: '/r/a' },
    'project/directory': { path: '/folder', standalone: true },
    'projectFs/trash': {},
    'projectFs/localPage/revokeOwner': {},
    'projectFs/localPage/origin': { origin: 'http://127.0.0.1:1' },
  });
  assert.equal(await lane.invoke('listProjectDirIn', [R, '']), listing);
  assert.equal(await lane.invoke('projectEntryPathIn', [R, 'a']), '/r/a');
  assert.equal(await lane.invoke('standaloneRoot', ['/folder']), '/folder');
  const registered = laneWith({ 'project/directory': { path: '/project' } }).lane;
  assert.equal(await registered.invoke('standaloneRoot', ['/project']), null);
  assert.equal(await lane.invoke('trashProjectEntryIn', [R, 'a']), null);
  assert.equal(await lane.invoke('localPageRevokeOwner', ['o']), null);
  assert.deepEqual(await lane.invoke('localPageOrigin', []), { origin: 'http://127.0.0.1:1' });
});

for (const [name, args, method, params] of CASES) {
  test(`${name}(${args.length} args) is ${method} with its named params`, () => {
    assert.deepEqual(routeDesktopOperation(name, args), { method, params });
  });
}

test('an argument the core has no param for is refused, not dropped', () => {
  assert.throws(() => routeDesktopOperation('gitCommit', [R, 'm', 'extra']), /takes at most 2 arguments/);
  assert.throws(() => routeDesktopOperation('updateSessionRetention', ['nope', 1]), /retention setting is invalid/);
  assert.throws(
    () => routeDesktopOperation('updateSessionRetention', ['sessionAutoDeleteCheckpoints', true]),
    /retention setting is invalid/
  );
  // A flag that is no boolean is refused before anything is written.
  for (const flag of ['yes', 'false', 0, 1, null, undefined]) {
    assert.throws(
      () => routeDesktopOperation('updateSetting', ['sessionAutoDeleteCheckpoints', flag]),
      /enabled must be a boolean/
    );
  }
  for (const flag of ['yes', 1, null]) {
    assert.throws(
      () => routeDesktopOperation('updateActivityRailPins', [['a'], flag]),
      /initializeIfMissing must be a boolean/
    );
  }
  assert.equal(routeDesktopOperation('updateActivityRailPins', [['a'], true]).params.mode, 'initializeIfMissing');
});

test('the routed operations are the spec map targets with params the Rust schema declares', () => {
  const wantedMethods = new Map(
    operations.map((row) => [
      row.name,
      row.target.kind === 'method' ? [row.target.target] : row.target.kind === 'methods' ? row.target.target : null,
    ])
  );
  assert.equal(operations.length, 178);
  assert.deepEqual(
    [...wantedMethods]
      .filter(([, methods]) => methods)
      .map(([name]) => name)
      .sort(),
    [
      ...ROUTED_DESKTOP_OPERATIONS.filter((name) => !ROOTED_NAMES.has(name)),
      ...UNROUTED_DESKTOP_OPERATIONS,
      ...ANNOUNCEMENTS.map(([name]) => name),
      'visualizeRemoteViewing',
      'browserRemoteWebrtcSignal',
    ].sort()
  );
  assert.throws(() => routeDesktopOperation('browserRemoteWebrtcSignal', ['client-1', {}]), { code: 'unknownMethod' });
  const covered = new Set(CASES.map(([name]) => name));
  assert.deepEqual(
    ROUTED_DESKTOP_OPERATIONS.filter((name) => !covered.has(name) && !ROOTED_NAMES.has(name)),
    []
  );
  for (const [name, _args, method, params] of CASES) {
    assert.ok(wantedMethods.get(name).includes(method), `${name} -> ${method}`);
    const schema = paramsSchema(method);
    if (method === 'host/state/set') continue; // an enum: `{key, value}`
    for (const param of Object.keys(params)) assert.ok(param in schema.properties, `${name}: ${param} of ${method}`);
    {
      const complete = CASES.filter(([other]) => other === name).reduce((best, entry) =>
        Object.keys(entry[3]).length > Object.keys(best[3]).length ? entry : best
      );
      for (const required of (schema.required ?? []).filter((field) => field !== 'opId')) {
        assert.ok(required in complete[3], `${name}: ${method} requires ${required}`);
      }
    }
  }
});

test('the lane sends the routed request through the connection and never falls back', async () => {
  const calls = [];
  const lane = createOperationLane({
    protocol: {
      notify: () => {},
      call: async (method, params) => {
        calls.push({ method, params });
        return { ok: true };
      },
    },
  });
  assert.deepEqual(await lane.invoke('gitBranches', [R]), { ok: true });
  assert.deepEqual(await lane.invoke('termProfiles', undefined), { ok: true });
  await assert.rejects(lane.invoke('gitPathspecChanges', [R]), { code: 'unknownMethod' });
  assert.deepEqual(calls, [
    { method: 'git/branches', params: { cwd: R } },
    { method: 'terminal/profiles', params: {} },
  ]);
});

// Node's reference-counted folder watcher raised `folder-changed` for the directory. A caller with no window of its own (the
// paired phones, through the relay's remote methods) gets the same from the project watch registry over the core's
// `fs/watch`: one watch per (directory, recursive) however many ask, ended with the last unwatch.
test('folderWatch / folderUnwatch share one fs/watch per directory and raise folder-changed for it', async () => {
  const events = [];
  const watched = [];
  const unwatched = [];
  const attached = [];
  let detached = 0;
  const lane = createOperationLane({
    protocol: {
      notify: () => {},
      call: async () => assert.fail('a folder watch is not a request of the operation lane'),
      attach: (owner) => {
        attached.push(owner);
        return () => (detached += 1);
      },
      watchFiles: async (owner, params) => void watched.push({ owner, params }),
      unwatchFiles: async (watchId) => void unwatched.push(watchId),
    },
    host: { emitDesktopEvent: (name, value) => events.push([name, value]) },
  });
  assert.equal(await lane.invoke('folderWatch', [R, true]), null);
  assert.equal(await lane.invoke('folderWatch', [R, true]), null);
  assert.equal(await lane.invoke('folderWatch', [`${R}-other`, false]), null);
  assert.equal(watched.length, 2);
  assert.equal(attached.length, 1);
  const { watchId, ...rest } = watched[0].params;
  assert.deepEqual(rest, { path: R, recursive: true });
  assert.equal(watched[0].owner, attached[0]);
  // Only this lane's watch ids are its own; the core's other `fs/changed` (a window's) are ignored.
  attached[0].notification('fs/changed', { watchId: 'w1:x', changedPaths: [], kind: 'modified' });
  attached[0].notification('fs/changed', { watchId, changedPaths: [`${R}/a.ts`], kind: 'modified' });
  assert.deepEqual(events, [['folder-changed', R]]);
  await lane.invoke('folderUnwatch', [R, true]);
  assert.deepEqual(unwatched, []);
  await lane.invoke('folderUnwatch', [R, true]);
  await lane.invoke('folderUnwatch', [`${R}-other`, false]);
  await new Promise((resolve) => setImmediate(resolve));
  assert.deepEqual(unwatched.sort(), [watchId, watched[1].params.watchId].sort());
  assert.equal(detached, 1);
  attached[0].notification('fs/changed', { watchId, changedPaths: [], kind: 'modified' });
  assert.equal(events.length, 1, 'an ended watch raises nothing');
});

// ---- replies: what the desktop gets back is what Node returned -------------------------------------------------

/** A lane over a fake core; `answers` maps a method to its reply. */
function laneWith(answers, notified = [], entries = []) {
  const calls = [];
  const lane = createOperationLane({
    protocol: {
      whenAppSnapshot: async () => ({ status: 'ready', entries }),
      notify: (method, params) => notified.push({ method, params }),
      call: async (method, params) => {
        calls.push({ method, params });
        const answer = answers[method];
        return typeof answer === 'function' ? answer(params) : answer;
      },
    },
  });
  return { lane, calls, notified };
}

test("termAttach answers a running tab as termEnsure does (the replay's lead unit put back) and null for one that is not", async () => {
  const { lane } = laneWith({
    'terminal/attach': ({ tabId }) =>
      tabId === 't1'
        ? {
            id: 't1',
            replay: 'x',
            replayLeadUnit: 0xdc00,
            sizeOwner: null,
            client: 'c1',
            subscription: { mode: 'snapshot' },
          }
        : null,
  });
  const answer = await lane.invoke('termAttach', ['t1']);
  assert.equal(answer.replay, '\udc00x');
  assert.equal('sizeOwner' in answer, false);
  assert.equal('client' in answer, false);
  assert.equal(await lane.invoke('termAttach', ['t2']), null);
});

test('upload chunks answer the bytes received; abort answers what the core said, false for an unknown upload', async () => {
  const { lane } = laneWith({ 'transfer/writeChunk': {}, 'transfer/abort': { aborted: true } });
  assert.deepEqual(await lane.invoke('serverUploadChunk', ['tr1', 8, 'AAAA']), { received: 11 });
  assert.equal(await lane.invoke('serverUploadAbort', ['tr1']), true);
  assert.equal(
    await laneWith({ 'transfer/abort': { aborted: false } }).lane.invoke('serverUploadAbort', ['gone']),
    false
  );
});

// Rows as mixdog-remote's `ClientInfo` serializes them into the `remote` section (roster.rs): camelCase, `pendingRemoval` only
// while an unpair is queued.
const client = (id, browser, createdAt, extra = {}) => ({
  id,
  name: id,
  platform: 'Android',
  browser,
  createdAt,
  lastSeenAt: createdAt,
  online: true,
  ...extra,
});
const REMOTE = {
  section: 'remote',
  key: null,
  revision: 1,
  value: {
    clients: [
      client('dev1', 'Mixdog App', 2_000),
      client('web', 'Safari', 2_000),
      client('old', 'Mixdog App', 100),
      client('gone', 'Mixdog App', 5_000, { pendingRemoval: true }),
    ],
  },
};

test('setNotificationPreferences refuses a device that is not paired before writing anything', async () => {
  const { lane, calls } = laneWith({}, [], [REMOTE]);
  for (const id of ['nobody', 'gone']) {
    await assert.rejects(
      lane.invoke('setNotificationPreferences', ['pc', true, id, {}]),
      /That device is not paired with this PC/
    );
  }
  assert.deepEqual(calls, []);
});

// ---- the five client notifications ------------------------------------------------------------------------------

const NOTIFICATIONS = [
  ['termWrite', ['t1', 'ls\r'], 'terminal/input', { tabId: 't1', data: 'ls\r' }, null],
  ['termResize', ['t1', 120, 30, 'phone-1'], 'terminal/resize', { tabId: 't1', cols: 120, rows: 30 }, null],
  ['publishUpdaterState', [{ status: 'idle' }], 'host/update/report', { state: { status: 'idle' } }, undefined],
  ['remoteAccessResume', [], 'host/power', { event: 'resume' }, null],
  ['remoteAccessSuspend', [], 'host/power', { event: 'suspend' }, null],
];

for (const [name, args, method, params, result] of NOTIFICATIONS) {
  test(`${name} is the notification ${method}, never a request`, async () => {
    const { lane, calls, notified } = laneWith({});
    assert.equal(await lane.invoke(name, args), result);
    assert.deepEqual(notified, [{ method, params }]);
    assert.deepEqual(calls, []);
  });
}
// ---- section reads and retired operations (desktop-ops-new-b) ----------------------------------------------------

const REMOTE_SECTION = {
  info: { relay: { clientUrl: 'u', token: 't', clients: [] }, enabled: true, connected: true },
  settings: { enabled: true, name: 'pc' },
  claims: [{ claimId: 'c1' }],
  clients: [],
  controllerKeys: [{ clientId: 'a', publicKey: 'k', unpaired: false }],
  owedKeys: { keys: ['k2'], unknown: 0 },
  pairCode: null,
  pushRegistered: [],
  disabled: false,
};

/** A lane over a connection that holds `sections` (name -> value) and answers `answers` (method -> reply). */
function sectionLane(sections, answers = {}) {
  const calls = [];
  const lane = createOperationLane({
    protocol: {
      notify: () => {},
      whenAppSnapshot: async () => ({
        status: 'ready',
        entries: Object.entries(sections).map(([section, value]) => ({ section, key: null, revision: 1, value })),
      }),
      call: async (method, params) => {
        calls.push({ method, params });
        return answers[method];
      },
    },
  });
  return { lane, calls };
}

test('a stubbed remote section (held value null) is read whole with its list method remoteAccess/state', async () => {
  const { lane, calls } = sectionLane({ remote: null }, { 'remoteAccess/state': REMOTE_SECTION });
  assert.equal(await lane.invoke('remoteAccessListClaims', []), REMOTE_SECTION.claims);
  assert.equal(await lane.invoke('remoteAccessOwedControllerKeys', []), REMOTE_SECTION.owedKeys);
  assert.deepEqual(calls, [
    { method: 'remoteAccess/state', params: {} },
    { method: 'remoteAccess/state', params: {} },
  ]);
  // A section that is not stubbed is never paged.
  const whole = sectionLane({ remote: REMOTE_SECTION });
  await whole.lane.invoke('remoteAccessSettings', []);
  assert.deepEqual(whole.calls, []);
});

// What `remoteAccessInfo(activate)` answers in each remote-access state. `before` is the `remote` section the Rust core holds in that
// state; `after` the value `remoteAccess/activate` answers (the state once `start(true)` ran).
const NOT_RUNNING = { relay: { clientUrl: '', token: '', clients: [] }, enabled: false };
const LIVE = (connected) => ({
  relay: { clientUrl: '<url>', token: '<token>', clients: [] },
  enabled: true,
  connected,
});
const held = (info, disabled) => ({ ...REMOTE_SECTION, info, disabled });
const NODE_STATES = {
  'fresh-no-relay-url': { before: held(NOT_RUNNING, false), after: held(NOT_RUNNING, false) },
  'fresh-live-relay-read-then-activate': { before: held(NOT_RUNNING, false), after: held(LIVE(false), false) },
  'fresh-live-relay-disabled': { before: held(NOT_RUNNING, true), after: held(NOT_RUNNING, true) },
  'activated-live-relay': { before: held(LIVE(false), false), after: held(LIVE(true), false) },
  'activated-disabled': { before: held(NOT_RUNNING, true), after: held(NOT_RUNNING, true) },
  'activated-unreachable-relay': { before: held(NOT_RUNNING, false), after: held(NOT_RUNNING, false) },
  'activated-no-relay-url': { before: held(NOT_RUNNING, false), after: held(NOT_RUNNING, false) },
};
const recorded = JSON.parse(readFileSync(new URL('./fixtures/remote-info-node-states.json', import.meta.url), 'utf8'));

for (const [name, state] of Object.entries(recorded.states)) {
  test(`remoteAccessInfo in "${name}" answers what Node answered, and activates exactly when Node did`, async () => {
    const { before, after } = NODE_STATES[name];
    // The lane's state evolves as the core's does: the activating op moves the held section to `after`.
    let current = before;
    const calls = [];
    const lane = createOperationLane({
      protocol: {
        notify: () => {},
        whenAppSnapshot: async () => ({
          status: 'ready',
          entries: [{ section: 'remote', key: null, revision: 1, value: current }],
        }),
        call: async (method) => {
          // The relay has not answered a listing yet in `before`: the core's listing finds the same state.
          if (method === 'remoteAccess/state') return current;
          calls.push(method);
          assert.equal(method, 'remoteAccess/activate');
          current = after;
          return after;
        },
      },
    });
    for (const step of state.steps) {
      const sent = calls.length;
      assert.deepEqual(
        await lane.invoke('remoteAccessInfo', [step.activate]),
        step.result,
        `${name} activate=${step.activate}`
      );
      // Every explicit read starts remote access, except while the user has switched access off.
      assert.equal(
        calls.length - sent,
        step.activate && !before.disabled ? 1 : 0,
        `${name} activate=${step.activate}: activating op`
      );
    }
  });
}

test('readSettings pages a config subtree the core published as a stub instead of reading defaults', async () => {
  const entries = [
    { section: 'config', key: 'desktop', revision: 1, value: null },
    { section: 'config', key: 'agent', revision: 1, value: { autoClear: { enabled: true } } },
  ];
  const { lane, calls } = laneWith(
    { 'config/read': { config: { desktop: { keepAwake: false, notificationVolume: 40 } } } },
    [],
    entries
  );
  const settings = await lane.invoke('readSettings', []);
  assert.equal(settings.keepAwake, false);
  assert.equal(settings.notificationVolume, 40);
  assert.deepEqual(calls, [{ method: 'config/read', params: { keys: ['desktop'] } }]);
});
