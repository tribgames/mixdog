// The phone-side download UI (GitHub #40): what chat links and generated media
// ask the host for, the transfer panel's retry/cancel/share behavior, and the
// action's gating on old hosts.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import { FileDownloadError } from '../shared/file-downloads.ts';
import { startFileDownload } from './file-download-panel.tsx';
import {
  MarkdownLink,
  MarkdownProjectContext,
  MarkdownSessionContext,
  MarkdownTranscriptItemContext,
} from './MarkdownLink.tsx';
import { installTestDom } from './test-support/test-dom.mjs';

const tick = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

/** A host whose `authorize` records the request and refuses `not-linked`. */
function refusingDownloads({ available = true } = {}) {
  const requests = [];
  return {
    requests,
    api: {
      available: () => available,
      authorize: async (request) => {
        requests.push(request);
        throw new FileDownloadError('not-linked', 'No reply links that file.');
      },
      begin: async () => assert.fail('never begins'),
      readRange: async () => assert.fail('never reads'),
      finish: async () => assert.fail('never finishes'),
      abort: async () => true,
    },
  };
}

function setup(t, api = {}) {
  const view = installTestDom(t, { rootId: 'root' });
  view.window.mixdogRemoteServer = 'https://relay.test';
  view.window.mixdogDesktop = api;
  const toasts = [];
  view.window.addEventListener(DESKTOP_TOAST_EVENT, (event) => toasts.push(event.detail.text));
  const doc = view.document;
  const panel = () => doc.querySelector('.file-downloads');
  const rowStatus = () => panel()?.querySelector('.file-download-status')?.textContent ?? null;
  const button = (label) => doc.querySelector(`button[aria-label="${label}"]`);
  const click = (element) =>
    act(async () => {
      element.dispatchEvent(new view.window.MouseEvent('click', { bubbles: true, cancelable: true }));
    });
  const render = async (element) => {
    await act(async () => view.root.render(element));
    await tick();
  };
  return { ...view, doc, toasts, panel, rowStatus, button, click, render };
}

const withContexts = (children, { session = 's1', item = '', project = 'C:/work' } = {}) =>
  React.createElement(
    MarkdownProjectContext.Provider,
    { value: project },
    React.createElement(
      MarkdownSessionContext.Provider,
      { value: session },
      React.createElement(MarkdownTranscriptItemContext.Provider, { value: item }, children)
    )
  );

async function dismissAll(f) {
  for (const close of f.doc.querySelectorAll('.file-downloads button[aria-label^="Dismiss"]')) await f.click(close);
  assert.equal(f.panel(), null);
}

test('a reply link downloads by its transcript row; a refusal stays as a reason', async (t) => {
  const host = refusingDownloads();
  const f = setup(t, { fileDownloads: host.api });
  await f.render(
    withContexts(React.createElement(MarkdownLink, { href: 'C:/out/build.zip' }, 'build'), { item: 'row-7' })
  );
  await f.click(f.doc.querySelector('a'));
  await tick();
  assert.deepEqual(host.requests, [
    { source: { kind: 'link', sessionId: 's1', itemId: 'row-7', href: 'C:/out/build.zip' }, purpose: 'save' },
  ]);
  assert.equal(f.rowStatus(), 'Only files this conversation links can be downloaded.');
  assert.equal(f.panel().querySelector('[role="alert"]') !== null, true);
  assert.equal(f.button('Retry download of build.zip'), null, 'a refusal no retry can change offers none');
  await dismissAll(f);
});

/** A scripted environment for the panel itself. */
function scriptedEnv({ authorize, sink = { kind: 'browser' }, deliver = async () => 'saved', size = 4 }) {
  const calls = [];
  const transfer = {
    transferId: 't1',
    name: 'report.pdf',
    size,
    mime: 'application/pdf',
    version: 'v',
    expiresAt: 0,
    rangeMaxBytes: 4,
  };
  return {
    calls,
    env: {
      api: {
        available: () => true,
        authorize: (request) => {
          calls.push('authorize');
          return authorize(request);
        },
        begin: async () => transfer,
        readRange: async (_id, offset, length) => ({
          transferId: 't1',
          offset,
          length,
          data: Buffer.alloc(length, 1).toString('base64'),
          version: 'v',
          eof: offset + length >= size,
        }),
        finish: async () => ({ transferId: 't1', size, version: 'v' }),
        abort: async (id) => {
          calls.push(`abort:${id}`);
          return true;
        },
      },
      sink: async () => sink,
      laneUrl: () => null,
      probeLane: async () => 'unavailable',
      deliver,
    },
  };
}

const grant = { grantId: 'g1', name: 'report.pdf', size: 4, mime: 'application/pdf', version: 'v', expiresAt: 0 };

test('a failed download stays with its reason until Retry succeeds; Dismiss clears it', async (t) => {
  const f = setup(t);
  let attempt = 0;
  const { env, calls } = scriptedEnv({
    authorize: async () => {
      attempt += 1;
      if (attempt === 1) throw new FileDownloadError('busy', 'busy');
      return grant;
    },
  });
  await act(async () =>
    startFileDownload({ kind: 'project', sessionId: 's1', relPath: 'report.pdf' }, 'report.pdf', env)
  );
  await tick();
  assert.equal(f.rowStatus(), 'Too many downloads are running. Wait for one to finish.');
  await f.click(f.button('Retry download of report.pdf'));
  await tick();
  assert.deepEqual(calls, ['authorize', 'authorize'], 'each try asks for a fresh grant');
  assert.equal(f.rowStatus(), 'Download started');
  assert.equal(f.panel().querySelector('[role="alert"]'), null);
  await dismissAll(f);
});

test('Cancel removes the row and releases a grant that arrives afterwards', async (t) => {
  const f = setup(t);
  let resolveGrant;
  const { env, calls } = scriptedEnv({
    authorize: () =>
      new Promise((resolve) => {
        resolveGrant = () => resolve(grant);
      }),
  });
  await act(async () =>
    startFileDownload({ kind: 'project', sessionId: 's1', relPath: 'report.pdf' }, 'report.pdf', env)
  );
  assert.equal(f.rowStatus(), 'Preparing download…');
  const progress = f.panel().querySelector('progress');
  const label = f.doc.getElementById(progress.getAttribute('aria-labelledby'));
  assert.equal(label?.textContent, 'report.pdf', 'the progress bar is named by its file');
  await f.click(f.button('Cancel download of report.pdf'));
  await tick();
  assert.equal(f.panel(), null, 'a cancel is not a failure');
  resolveGrant();
  await tick();
  assert.deepEqual(calls, ['authorize', 'abort:g1']);
});

/** A native shell with scripted finish and share answers. */
function nativeShell({ persisted, shares = [{ ok: false, error: 'cancelled' }], finish } = {}) {
  const shared = [];
  const call = async (method, args) => {
    if (method === 'fileSaveBegin') return { ok: true, handle: 'h' };
    if (method === 'fileSaveWrite') return { ok: true, handle: 'h', written: args.offset + 4 };
    if (method === 'fileSaveFinish') {
      if (finish) await finish();
      return {
        ok: true,
        handle: 'h',
        displayName: 'report.pdf',
        size: 4,
        ...(persisted === undefined ? {} : { persisted }),
      };
    }
    if (method === 'fileSaveShare') {
      shared.push(args.handle);
      return shares.shift();
    }
    return null;
  };
  return { call, shared };
}

test('a file kept only in staging is never called saved: it waits for Share again', async (t) => {
  const f = setup(t);
  const shell = nativeShell({
    persisted: false,
    shares: [
      { ok: true, shared: false },
      { ok: false, error: 'cancelled' },
      { ok: true, shared: true },
    ],
  });
  const native = scriptedEnv({ authorize: async () => grant, sink: { kind: 'native', call: shell.call } });
  await act(async () => startFileDownload({ kind: 'media', sessionId: 's1', assetId: 'a' }, 'report.pdf', native.env));
  await tick();
  assert.equal(f.rowStatus(), 'Not saved yet — share it to keep it');
  assert.equal(f.panel().querySelector('[role="alert"]'), null);
  await f.click(f.button('Share report.pdf again'));
  await tick();
  assert.equal(f.rowStatus(), 'Not saved yet — share it to keep it', 'a second dismissal keeps the row');
  await f.click(f.button('Share report.pdf again'));
  await tick();
  assert.equal(f.rowStatus(), 'Shared');
  assert.deepEqual(shell.shared, ['h', 'h', 'h'], 'every share names the finished handle');
  assert.equal(f.button('Share report.pdf again'), null);
  await dismissAll(f);

  const expiring = nativeShell({
    persisted: false,
    shares: [
      { ok: true, shared: false },
      { ok: false, error: 'unknown-handle' },
    ],
  });
  const expired = scriptedEnv({ authorize: async () => grant, sink: { kind: 'native', call: expiring.call } });
  await act(async () => startFileDownload({ kind: 'media', sessionId: 's1', assetId: 'a' }, 'report.pdf', expired.env));
  await tick();
  await f.click(f.button('Share report.pdf again'));
  await tick();
  assert.equal(f.rowStatus(), 'The unsaved copy on this device expired. Download it again.');
  assert.ok(f.button('Retry download of report.pdf'));
  await dismissAll(f);

  const dismissed = nativeShell({ persisted: false, shares: [{ ok: true, shared: false }] });
  const leaving = scriptedEnv({ authorize: async () => grant, sink: { kind: 'native', call: dismissed.call } });
  await act(async () => startFileDownload({ kind: 'media', sessionId: 's1', assetId: 'a' }, 'report.pdf', leaving.env));
  await tick();
  await dismissAll(f);
});

test('a cancel during the native finish reports a kept file without sharing it', async (t) => {
  const f = setup(t);
  let release;
  const shell = nativeShell({
    persisted: true,
    finish: () =>
      new Promise((resolve) => {
        release = resolve;
      }),
  });
  const native = scriptedEnv({ authorize: async () => grant, sink: { kind: 'native', call: shell.call } });
  await act(async () => startFileDownload({ kind: 'media', sessionId: 's1', assetId: 'a' }, 'report.pdf', native.env));
  await tick();
  assert.equal(f.rowStatus(), 'Saving on this device…');
  await f.click(f.button('Cancel download of report.pdf'));
  release();
  await tick();
  assert.equal(f.rowStatus(), 'Cancelled after the file was already saved to this device.');
  assert.deepEqual(shell.shared, []);
  await dismissAll(f);
});
