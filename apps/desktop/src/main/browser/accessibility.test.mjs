import assert from 'node:assert/strict';
import test from 'node:test';

import { buildAccessibilitySnapshot } from './accessibility.ts';
import { passwordInputsFromDomSnapshot, readAccessibilityTargets } from './snapshot-accessibility-read.ts';
import { protectSecretNodes } from './visual-privacy.ts';

const property = (name, value) => ({ name, value: { value } });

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
