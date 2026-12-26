import assert from 'node:assert/strict';
import test from 'node:test';

import { buildAccessibilitySnapshot } from './accessibility.ts';
import { fileInputsFromDomSnapshot } from './snapshot-capture.ts';
import { passwordInputsFromDomSnapshot, readAccessibilityTargets } from './snapshot-accessibility-read.ts';
import { protectSecretNodes } from './visual-privacy.ts';

const property = (name, value) => ({ name, value: { value } });

test('file inputs carry accept and multiple, keywords match with OR, and an empty filter counts the page', () => {
  const build = (query) =>
    buildAccessibilitySnapshot({
      snapshotId: 'p3-s1',
      pageInfo: {
        url: 'https://example.test/',
        title: 'Upload',
        scrollY: 0,
        scrollHeight: 600,
        viewportHeight: 600,
        viewportWidth: 800,
        text: 'Upload',
      },
      targets: [
        {
          nodes: [
            { nodeId: 'choose', role: { value: 'button' }, name: { value: 'Choose files' }, backendDOMNodeId: 7 },
            { nodeId: 'cancel', role: { value: 'button' }, name: { value: 'Cancel' }, backendDOMNodeId: 8 },
          ],
          bounds: new Map(),
          fileInputs: new Map([[7, { accept: 'image/png', multiple: true }]]),
        },
      ],
      query,
      maxElements: 10,
      textChars: 100,
    }).payload;
  const plain = build(undefined);
  assert.deepEqual(plain.elements[0].states, ['file-input', 'accept=image/png', 'multiple']);
  assert.equal(plain.elements[1].states, undefined);
  assert.equal(plain.unfilteredElements, 2);
  const none = build('nothing');
  assert.deepEqual(none.elements, []);
  assert.equal(none.unfilteredElements, 2);
  assert.deepEqual(
    build('cancel files').elements.map((entry) => entry.name),
    ['Cancel', 'Choose files']
  );
  assert.deepEqual(
    build('/^choose/i').elements.map((entry) => entry.name),
    ['Choose files']
  );
});

test('icon-font glyphs are dropped from accessible names', () => {
  const { payload } = buildAccessibilitySnapshot({
    snapshotId: 'p3-s1',
    pageInfo: {
      url: 'https://example.test/',
      title: 'Login',
      scrollY: 0,
      scrollHeight: 600,
      viewportHeight: 600,
      viewportWidth: 800,
      text: '',
    },
    targets: [
      {
        nodes: [{ nodeId: 'login', role: { value: 'button' }, name: { value: '\uF090 Login' }, backendDOMNodeId: 7 }],
        bounds: new Map(),
        fileInputs: new Map(),
      },
    ],
    maxElements: 10,
    textChars: 100,
  });
  assert.equal(payload.elements[0].name, 'Login');
});

test('DOM snapshot attributes identify file inputs by backend node', () => {
  const strings = ['INPUT', 'type', 'file', 'accept', ' .pdf ', 'multiple', '', 'DIV', 'text'];
  const fileInputs = fileInputsFromDomSnapshot(strings, [
    {
      nodes: {
        backendNodeId: [10, 11, 12],
        nodeName: [0, 0, 7],
        attributes: [[1, 2, 3, 4, 5, 6], [1, 8], []],
      },
    },
  ]);
  assert.deepEqual([...fileInputs.entries()], [[10, { accept: '.pdf', multiple: true }]]);
});

test('a password input is a sensitive element: its value is withheld even though the tree calls it a textbox', () => {
  const strings = ['INPUT', 'type', 'Password', 'email'];
  const passwordInputs = passwordInputsFromDomSnapshot(strings, [
    {
      nodes: {
        backendNodeId: [20, 21],
        nodeName: [0, 0],
        attributes: [
          [1, 3],
          [1, 2],
        ],
      },
    },
  ]);
  assert.deepEqual([...passwordInputs], [21]);
  const { payload } = buildAccessibilitySnapshot({
    snapshotId: 'p4-s1',
    pageInfo: {
      url: 'https://example.test/login',
      title: 'Sign in',
      scrollY: 0,
      scrollHeight: 600,
      viewportHeight: 600,
      viewportWidth: 800,
      text: '',
    },
    targets: [
      {
        nodes: [
          { nodeId: 'email', role: { value: 'textbox' }, name: { value: 'Email' }, backendDOMNodeId: 20 },
          {
            nodeId: 'pass',
            role: { value: 'textbox' },
            name: { value: 'Password' },
            value: { value: '••••' },
            backendDOMNodeId: 21,
          },
        ],
        bounds: new Map(),
        fileInputs: new Map(),
        passwordInputs,
      },
    ],
    maxElements: 10,
    textChars: 100,
  });
  const [email, pass] = payload.elements;
  assert.equal(email.sensitive, undefined);
  assert.equal(pass.sensitive, true);
  assert.ok(!pass.value);
  assert.equal(pass.filled, true, 'a secret that holds a value is marked filled, the value itself is not kept');
});

test('a plain field the host filled a secret into withholds its whole value; a field with a like text keeps its own', async () => {
  const guest = {};
  const key = 'k0123456'.repeat(100);
  protectSecretNodes(guest, [20]);
  const field = (id, value) => ({
    nodeId: `n${id}`,
    role: { value: 'textbox' },
    name: { value: `Field ${id}` },
    value: { value },
    backendDOMNodeId: id,
  });
  const cdp = {
    call: async (_guest, method) =>
      method === 'Accessibility.getFullAXTree'
        ? { nodes: [field(20, key), field(21, key.slice(0, 80))] }
        : { documents: [], strings: [] },
  };
  const { snapshots } = await readAccessibilityTargets(cdp, guest, new Map());
  const { payload } = buildAccessibilitySnapshot({
    snapshotId: 'p4-s3',
    pageInfo: {
      url: 'https://example.test/keys',
      title: 'Keys',
      scrollY: 0,
      scrollHeight: 600,
      viewportHeight: 600,
      viewportWidth: 800,
      text: '',
    },
    targets: snapshots,
    maxElements: 10,
    textChars: 100,
  });
  const [filled, other] = payload.elements;
  assert.ok(!filled.value);
  assert.deepEqual([filled.sensitive, filled.filled], [true, true]);
  assert.equal(other.value, key.slice(0, 80));
});

test('an empty password input is sensitive but not filled', () => {
  const { payload } = buildAccessibilitySnapshot({
    snapshotId: 'p4-s2',
    pageInfo: {
      url: 'https://example.test/login',
      title: 'Sign in',
      scrollY: 0,
      scrollHeight: 600,
      viewportHeight: 600,
      viewportWidth: 800,
      text: '',
    },
    targets: [
      {
        nodes: [
          {
            nodeId: 'pass',
            role: { value: 'textbox' },
            name: { value: 'Password' },
            value: { value: '' },
            backendDOMNodeId: 21,
          },
        ],
        bounds: new Map(),
        fileInputs: new Map(),
        passwordInputs: new Set([21]),
      },
    ],
    maxElements: 10,
    textChars: 100,
  });
  assert.equal(payload.elements[0].sensitive, true);
  assert.equal(payload.elements[0].filled, undefined);
});

test('accessibility snapshot keeps actionable refs, cross-frame text, hierarchy, and degradation warnings', () => {
  const result = buildAccessibilitySnapshot({
    snapshotId: 'p1-s1',
    pageInfo: {
      url: 'https://example.test/',
      title: 'Example',
      scrollY: 0,
      scrollHeight: 800,
      viewportHeight: 600,
      viewportWidth: 800,
      text: 'Top page text',
    },
    targets: [
      {
        nodes: [
          {
            nodeId: 'root',
            role: { value: 'RootWebArea' },
            name: { value: 'Example' },
            backendDOMNodeId: 1,
            properties: [property('focusable', true)],
          },
          {
            nodeId: 'button',
            parentId: 'root',
            role: { value: 'button' },
            name: { value: 'Continue' },
            backendDOMNodeId: 2,
          },
        ],
        bounds: new Map([[2, [10, 10, 100, 30]]]),
      },
      {
        sessionId: 'frame-session',
        nodes: [
          {
            nodeId: 'frame-text',
            role: { value: 'StaticText' },
            name: { value: 'Cross-frame evidence' },
            backendDOMNodeId: 10,
          },
          {
            nodeId: 'frame-link',
            parentId: 'frame-text',
            role: { value: 'link' },
            name: { value: 'Frame link' },
            backendDOMNodeId: 11,
          },
        ],
        bounds: new Map([[11, [20, 20, 90, 20]]]),
        layoutError: 'layout unavailable',
      },
    ],
    maxElements: 20,
    textChars: 500,
  });

  assert.deepEqual(
    result.payload.elements.map((entry) => entry.role),
    ['button', 'link']
  );
  assert.equal(result.payload.elements[0].depth, 1);
  assert.match(result.payload.text, /Top page text Cross-frame evidence/);
  assert.equal(result.payload.viewportWidth, 800);
  assert.deepEqual(result.payload.warnings, ['Layout metadata unavailable: layout unavailable']);
  assert.equal(result.refs.length, 2);
  assert.equal(result.refs[1].sessionId, 'frame-session');
});

test('semantic snapshot queries rank accessible names and ignore matches found only in URL query tokens', () => {
  const result = buildAccessibilitySnapshot({
    snapshotId: 'p2-s1',
    pageInfo: {
      url: 'https://example.test/issues?q=download',
      title: 'Issues',
      scrollY: 0,
      scrollHeight: 800,
      viewportHeight: 600,
      viewportWidth: 800,
      text: 'Issue search',
    },
    targets: [
      {
        nodes: [
          {
            nodeId: 'sign-in',
            role: { value: 'link' },
            name: { value: 'Sign in' },
            backendDOMNodeId: 1,
            properties: [property('url', 'https://example.test/login?return_to=%2Fissues%3Fq%3Ddownload')],
          },
          {
            nodeId: 'named',
            role: { value: 'button' },
            name: { value: 'Download report' },
            backendDOMNodeId: 2,
          },
          {
            nodeId: 'path',
            role: { value: 'link' },
            name: { value: 'Release asset' },
            backendDOMNodeId: 3,
            properties: [property('url', 'https://example.test/downloads/latest?token=tracking')],
          },
          {
            nodeId: 'search-value',
            role: { value: 'searchbox' },
            name: { value: 'Issue search' },
            value: { value: 'download' },
            backendDOMNodeId: 4,
          },
          {
            nodeId: 'focusable-wrapper',
            role: { value: 'listitem' },
            name: { value: 'Download report' },
            backendDOMNodeId: 5,
            properties: [property('focusable', true)],
          },
          {
            nodeId: 'named-link',
            role: { value: 'link' },
            name: { value: 'Download report' },
            backendDOMNodeId: 6,
            properties: [property('url', 'https://example.test/downloads/report')],
          },
        ],
        bounds: new Map([
          [1, [10, 10, 100, 20]],
          [2, [10, 40, 100, 20]],
          [3, [10, 70, 100, 20]],
          [4, [10, 100, 100, 20]],
          [5, [10, 130, 100, 20]],
          [6, [10, 160, 100, 20]],
        ]),
      },
    ],
    query: 'download',
    maxElements: 20,
    textChars: 500,
  });

  assert.deepEqual(
    result.payload.elements.map((entry) => [entry.name, entry.matchField]),
    [
      ['Download report', 'name'],
      ['Download report', 'name'],
      ['Download report', 'name'],
      ['Release asset', 'href'],
      ['Issue search', 'value'],
    ]
  );
  assert.equal(result.payload.elements[0].role, 'link');
  assert.equal(result.payload.elements[1].role, 'button');
  assert.equal(result.payload.elements[2].role, 'listitem');
  assert.ok(
    result.payload.elements.findIndex((entry) => entry.name === 'Release asset') <
      result.payload.elements.findIndex((entry) => entry.name === 'Issue search')
  );
  assert.equal(
    result.payload.elements.some((entry) => entry.name === 'Sign in'),
    false
  );
});
