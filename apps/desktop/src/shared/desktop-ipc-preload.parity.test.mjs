import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { DESKTOP_IPC } from './contract-ipc.ts';
import { DIRECT_KEYS } from './desktop-api-split.ts';

const SRC = fileURLToPath(new URL('../', import.meta.url));

function sources(directory) {
  const walk = (dir) =>
    fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
      if (entry.isDirectory()) return entry.name === 'node_modules' ? [] : walk(path.join(dir, entry.name));
      return [path.join(dir, entry.name)];
    });
  return walk(path.join(SRC, directory))
    .filter((file) => /\.tsx?$/.test(file) && !/\.(test|d)\./.test(file))
    .map((file) => fs.readFileSync(file, 'utf8'))
    .join('\n');
}

const MAIN = sources('main');
const PRELOAD = sources('preload');

/** `HOST_EXTRAS_IPC` is the host-extras table of main/ipc-host-extras.ts: DESKTOP_IPC channels under their own names. */
const channel = (name) => String.raw`(?:DESKTOP_IPC|HOST_EXTRAS_IPC)\.${name}\b`;
const call = (callee, name) => new RegExp(String.raw`(?:^|[^A-Za-z0-9_])${callee}\(\s*${channel(name)}`);

/** How the preload reaches a channel: `invoke`, `send` (fire and forget to `ipcMain.on`), `listen` (main sends), or `null`. */
function preloadKind(name) {
  if (call('(?:invokeIpc|[A-Za-z]*\\.invoke)', name).test(PRELOAD)) return 'invoke';
  if (call('[A-Za-z]*\\.(?:send|sendSync)', name).test(PRELOAD)) return 'send';
  if (call('(?:subscribeIpc|[A-Za-z]*\\.on)', name).test(PRELOAD)) return 'listen';
  return new RegExp(channel(name)).test(PRELOAD) ? 'other' : null;
}

/** `handle(DESKTOP_IPC.x, fn)`, or a `[DESKTOP_IPC.x, fn]` row of a table a registration loop hands to `ipcMain.handle`. */
const mainHandles = (name) =>
  call('(?:handle|[A-Za-z]*\\.handle)', name).test(MAIN) ||
  new RegExp(String.raw`\[\s*(?://[^\n]*\n\s*)*${channel(name)}\s*,\s*(?:async\s*)?\(`).test(MAIN);
const mainListens = (name) => call('[A-Za-z]*\\.(?:on|once|removeListener)', name).test(MAIN);
const mainNames = (name) => new RegExp(channel(name)).test(MAIN);

const KEYS = Object.keys(DESKTOP_IPC);
const DIRECT = new Set(Object.values(DIRECT_KEYS).flat());

const DIRECT_EVENT_CHANNELS = new Set([
  'folderChanged',
  'lspDiagnostics',
  'lspStatus',
  'relayPayloadRefused',
  'remoteAccessInfo',
  'remotePairCode',
  'settingsChanged',
  'turnReviewChanged',
  'orchestrationModeChanged',
  'activityRailPinsChanged',
  'providerModelsChanged',
  'terminalRunClaim',
  'sessionsChanged',
  'agentPoolChanged',
  'remoteClientClaim',
  'remoteAccessSettingsChanged',
  'termData',
  'termSizeOwner',
  'termActivityChanged',
]);

test('main registers or sends every channel of DESKTOP_IPC the direct API does not serve', () => {
  // A direct member (and the event channel of one) is answered by the renderer over its own core connection
  // (renderer/core-direct), so main has no handler for it.
  const unnamed = KEYS.filter((name) => !mainNames(name) && !DIRECT.has(name) && !DIRECT_EVENT_CHANNELS.has(name));
  assert.deepEqual(unnamed, [], 'a channel nothing in main handles, listens to or sends');
});

test('every channel the preload names is served by main in the way the preload uses it', () => {
  const wrong = [];
  for (const name of KEYS) {
    const kind = preloadKind(name);
    if (kind === null) continue;
    if (kind === 'invoke' && !mainHandles(name)) wrong.push(`${name}: the preload invokes it and main has no handler`);
    if (kind === 'send' && !mainListens(name)) wrong.push(`${name}: the preload sends it and main has no listener`);
    if (kind === 'listen' && (mainHandles(name) || !mainNames(name)))
      wrong.push(`${name}: the preload listens and main never sends it`);
    if (kind === 'other' && !mainNames(name)) wrong.push(`${name}: the preload names it and main does not`);
  }
  assert.deepEqual(wrong, []);
});
