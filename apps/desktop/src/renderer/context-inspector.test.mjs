import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';
import { ContextBody } from './ContextBody.tsx';
import { parseStreamingMarkdownAst } from './markdown-worker-client.ts';
import { t } from './i18n.ts';

function installContextDom(context) {
  const dom = new JSDOM('<!doctype html><html><body><div id="root"></div></body></html>', { url: 'http://localhost/' });
  const previous = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    act: globalThis.IS_REACT_ACT_ENVIRONMENT,
  };
  globalThis.window = dom.window;
  globalThis.document = dom.window.document;
  globalThis.HTMLElement = dom.window.HTMLElement;
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const root = createRoot(document.getElementById('root'));
  context.after(async () => {
    await act(() => root.unmount());
    globalThis.window = previous.window;
    globalThis.document = previous.document;
    globalThis.HTMLElement = previous.HTMLElement;
    globalThis.IS_REACT_ACT_ENVIRONMENT = previous.act;
    dom.window.close();
  });
  return root;
}

const click = (selector) =>
  act(async () => {
    document.querySelector(selector).click();
  });

const PREVIEW_TEXT = '# PRIVATE_PREVIEW\n\n**Formatted**\n\n- Item\n\n<script>not executable</script>';

async function mountPreviewInspector(context) {
  const root = installContextDom(context);
  const requests = [];
  const inspection = {
    revision: 'first',
    estimatedTokens: 20,
    categories: [{ key: 'system', label: 'System prompt', tokens: 20, count: 1 }],
    entries: [{ id: 'message:0', category: 'system', label: 'Rules', tokens: 20, kind: 'instruction' }],
  };
  const status = {
    sessionId: 'test',
    contextWindow: 100,
    rawContextWindow: 120,
    measurement: { source: 'last_api_request', tokens: 30 },
    inspection,
  };
  const pending = { deferred: false, release: null };
  await parseStreamingMarkdownAst(PREVIEW_TEXT);
  const request = async (capability, args) => {
    requests.push({ capability, args });
    if (pending.deferred)
      return new Promise((resolve) => {
        pending.release = resolve;
      });
    return { inspection: { preview: { id: 'message:0', text: PREVIEW_TEXT } } };
  };
  const render = () => act(() => root.render(React.createElement(ContextBody, { status, snapshot: {}, request })));
  await render();
  return { inspection, pending, render, requests, status };
}

const openFirstEntry = async () => {
  await click('button[data-context-key="system"]');
  await click('.context-entry-list button');
};

test('a selected entry previews as formatted markdown without executing its html', async (context) => {
  await mountPreviewInspector(context);
  await openFirstEntry();
  assert.equal(document.querySelector('.context-preview-content h1').textContent, 'PRIVATE_PREVIEW');
  assert.equal(document.querySelector('.context-preview-content strong').textContent, 'Formatted');
  assert.equal(document.querySelector('.context-preview-content li').textContent, 'Item');
  assert.equal(document.querySelector('script'), null);
});

test('external agent self-compaction (negative hostInspectionGap) reconciles ContextInspector to reported usage without overflow', async (context) => {
  const root = installContextDom(context);
  const inspection = {
    revision: 'acp-compact',
    estimatedTokens: 1_500_000,
    categories: [
      { key: 'system', label: 'System prompt', tokens: 20_000, count: 1 },
      { key: 'tools', label: 'System tools', tokens: 20_000, count: 2 },
      { key: 'mcp', label: 'MCP tools', tokens: 10_000, count: 1 },
      { key: 'messages', label: 'Messages', tokens: 1_450_000, count: 2 },
    ],
    entries: [
      { id: 'sys:0', category: 'system', label: 'Prompt', tokens: 20_000, kind: 'instruction' },
      { id: 'tool:read', category: 'tools', group: 'active', label: 'read', tokens: 15_000, kind: 'tool' },
      {
        id: 'overhead:0',
        category: 'tools',
        group: 'overhead',
        label: 'Request framing',
        tokens: 5_000,
        kind: 'overhead',
      },
      { id: 'mcp:0', category: 'mcp', group: 'active', label: 'mcp.list', tokens: 10_000, kind: 'tool' },
      {
        id: 'message:0',
        category: 'messages',
        group: 'user',
        label: 'User 1',
        tokens: 450_000,
        kind: 'message',
        role: 'user',
        ordinal: 1,
      },
      {
        id: 'message:1',
        category: 'messages',
        group: 'assistant',
        label: 'Assistant 1',
        tokens: 1_000_000,
        kind: 'message',
        role: 'assistant',
        ordinal: 1,
      },
    ],
  };
  const status = {
    sessionId: 'acp-compacted',
    contextWindow: 1_000_000,
    measurement: { source: 'last_api_request', tokens: 210_000 },
    messages: { semantic: { system: { tokens: 20_000 }, chat: { tokens: 1_450_000 } } },
    request: {
      toolSchemaBreakdown: { code: { tokens: 15_000 }, mcp: { tokens: 10_000 } },
      requestOverheadTokens: 5_000,
    },
    inspection,
  };
  await act(() =>
    root.render(
      React.createElement(ContextBody, { status, snapshot: { provider: 'acp-codex' }, request: async () => ({}) })
    )
  );
  // Header shows 21% usage; inspector must match 21% used / 79% free with zero overflow.
  assert.match(document.querySelector('.context-usage-heading').textContent, /210k \/ 1\.0m · 21%/);
  assert.equal(document.querySelector('[data-context-key="system"] strong').textContent, '20,000');
  assert.equal(
    document.querySelector('[data-context-key="tools"] strong').textContent,
    '15,000',
    'provider HTTP overhead entry is omitted on external agent sessions'
  );
  assert.equal(
    document.querySelector('[data-context-key="tools"] small').textContent,
    t('{{count}} items', { count: 1 })
  );
  assert.equal(document.querySelector('[data-context-key="mcp"] strong').textContent, '10,000');
  assert.equal(document.querySelector('[data-context-key="messages"] strong').textContent, '165,000');
  assert.equal(document.querySelector('.context-mix-row[data-context-key="free"]'), null);
  const map = document.querySelector('.context-block-map');
  assert.doesNotMatch(map.getAttribute('aria-label'), /Estimated content exceeds the context window\./);
  assert.ok(map.querySelectorAll('i[data-context-key="free"]').length >= 90, 'block map shows ~79% free cells');
  assert.equal(document.querySelector('[data-context-key="host"]'), null, 'no host row when estimate exceeded used');
  // Opening Tools confirms the overhead entry was stripped.
  await click('button[data-context-key="tools"]');
  assert.doesNotMatch(document.querySelector('.context-entry-list').textContent, /Request framing/);
});

const entryOf = (id, category, group, tokens, more = {}) => ({
  id,
  category,
  group,
  label: id,
  tokens,
  kind: 'instruction',
  ...more,
});
const inspectorFigure = (key) =>
  document.querySelector(`.context-mix-list [data-context-key="${key}"] strong`)?.textContent;
const groupFigures = () =>
  [...document.querySelectorAll('.context-entry-group-head strong')].map((node) => node.textContent);

test('the measured total wins over larger parts: counts that fit stay, the estimates divide the rest', async (context) => {
  const root = installContextDom(context);
  const inspection = {
    revision: 'fits',
    estimatedTokens: 500,
    categories: [
      { key: 'system', label: 'System messages', tokens: 200, count: 1, tokenSource: 'provider' },
      { key: 'user', label: 'User messages', tokens: 300, count: 2, tokenSource: 'mixed' },
    ],
    entries: [
      entryOf('message:0', 'system', 'instruction', 200),
      entryOf('message:1', 'user', 'user', 40, { tokenSource: 'tokenizer' }),
      entryOf('message:2', 'user', 'reminder', 260),
    ],
  };
  const status = { contextWindow: 1000, measurement: { source: 'last_api_request', tokens: 400 }, inspection };
  await act(() => root.render(React.createElement(ContextBody, { status, snapshot: {}, request: async () => ({}) })));
  assert.deepEqual([inspectorFigure('system'), inspectorFigure('user')], ['200', '200']);
  assert.equal(inspectorFigure('used'), undefined, 'nothing is left unattributed');
  await click('button[data-context-key="user"]');
  assert.deepEqual(groupFigures(), ['160', '40']);
});
