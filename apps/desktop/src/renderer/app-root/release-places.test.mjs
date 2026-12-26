import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window } = installTestDom(null, { expose: ['navigator', 'Element', 'HTMLElement', 'Node'] });
const { releaseWays } = await import('./release-places.ts');
const { RELEASE_PLACES } = await import('../settings/changelog.ts');

test.after(() => window.close());

const ways = (work) => {
  const opened = [];
  const all = releaseWays({
    openFiles: (path) => opened.push(path),
    projectPaths: [],
    selection: undefined,
    sessions: [],
    ...work,
  });
  return { all, opened };
};

test('every place an item can name has its way', () => {
  assert.deepEqual(Object.keys(ways().all).sort(), [...RELEASE_PLACES].sort());
});

test('the files open for the project in use, else for the first there is; without one there is no way', () => {
  assert.equal(ways({ projectPaths: [''] }).all['panel:files'](), null);
  for (const [projectPaths, path] of [
    [['C:/used', 'C:/first'], 'C:/used'],
    [['', 'C:/first'], 'C:/first'],
  ]) {
    const { all, opened } = ways({ projectPaths });
    all['panel:files']()();
    assert.deepEqual(opened, [path]);
  }
});

test('a window opens for a conversation, on a device that has windows', (t) => {
  t.after(() => delete window.mixdogDesktop);
  const way = (work) => ways(work).all['window:conversation']();
  const shown = { selection: { kind: 'session', id: 'shown' } };
  assert.equal(way(shown), null, 'a phone has none');
  window.mixdogDesktop = { separate: {} };
  assert.equal(typeof way(shown), 'function');
  assert.equal(typeof way({ sessions: [{ id: 'other' }] }), 'function');
  const none = [
    { id: 'agent', agentSession: true },
    { id: 'old', archived: true },
  ];
  assert.equal(way({ sessions: none }), null, 'neither an agent’s nor an archived one');
});
