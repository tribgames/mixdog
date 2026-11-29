import assert from 'node:assert/strict';
import test from 'node:test';

import { clippyDepPackages } from './clippy-graph.mjs';

const pkg = (name, deps = [], { member = true } = {}) => ({
  id: `${name} 0.1.0`,
  name,
  member,
  dependencies: deps.map((dep) => (typeof dep === 'string' ? { name: dep, kind: null } : dep)),
});

const metaOf = (list) => ({
  workspace_members: list.filter((p) => p.member).map((p) => p.id),
  packages: list,
});

test('clippyDepPackages collects normal, build and root dev workspace dependencies without non-root dev dependencies', () => {
  const meta = metaOf([
    pkg('daemon', [
      'core',
      { name: 'build-helper', kind: 'build' },
      { name: 'testkit', kind: 'dev' },
      'external-crate',
    ]),
    pkg('core', ['base', { name: 'core-only-dev', kind: 'dev' }]),
    pkg('build-helper', ['base']),
    pkg('testkit', ['testkit-dep', { name: 'testkit-dev', kind: 'dev' }]),
    pkg('testkit-dep', []),
    pkg('base', []),
    pkg('core-only-dev', []),
    pkg('testkit-dev', []),
    pkg('unrelated', ['core']),
    pkg('external-crate', [], { member: false }),
  ]);

  assert.deepEqual(clippyDepPackages(meta, 'daemon'), ['base', 'build-helper', 'core', 'testkit', 'testkit-dep']);
});

test('clippyDepPackages fails when the root package is absent from the workspace', () => {
  assert.throws(() => clippyDepPackages(metaOf([pkg('other')]), 'missing'), /workspace package "missing" not found/);
});
