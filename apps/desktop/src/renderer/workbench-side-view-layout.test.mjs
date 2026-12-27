import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { WorkbenchSidePanel, normalizeWorkbenchSideViewLayout } from './workbench-side-view-layout.tsx';

test('switching side groups preserves mounted controls, drafts and scroll positions', async (t) => {
  const { root, document } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const mounts = new Map();
  const activity = new Map();
  function View({ id, active }) {
    const [count, setCount] = React.useState(0);
    // biome-ignore lint/correctness/useExhaustiveDependencies: counts mounts only, so it must run once
    React.useEffect(() => {
      mounts.set(id, (mounts.get(id) ?? 0) + 1);
    }, []);
    React.useLayoutEffect(() => {
      activity.set(id, active);
    }, [active, id]);
    return React.createElement(
      'div',
      { 'data-view': id },
      React.createElement('input', { defaultValue: '' }),
      React.createElement('button', { type: 'button', onClick: () => setCount((value) => value + 1) }, String(count))
    );
  }
  const groups = [['sessions', 'projects'], ['agents']];
  const descriptors = new Map(groups.flat().map((id) => [id, { id, label: id, icon: () => null }]));
  const render = (activeRoot, open = true, currentGroups = groups) =>
    root.render(
      React.createElement(WorkbenchSidePanel, {
        side: 'left',
        open,
        embedded: true,
        groups: currentGroups,
        activeRoot,
        descriptors,
        onSelect() {},
        renderView: (id, active) => React.createElement(View, { id, active }),
      })
    );
  await act(async () => render('sessions'));
  const session = document.querySelector('[data-view="sessions"]');
  const project = document.querySelector('[data-view="projects"]');
  const input = session.querySelector('input');
  input.value = 'unfinished draft';
  session.scrollTop = 47;
  await act(async () => session.querySelector('button').click());
  assert.equal(session.querySelector('button').textContent, '1');

  await act(async () => render('agents'));
  const agent = document.querySelector('[data-view="agents"]');
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
  assert.equal(document.querySelector('[data-view="projects"]'), project);
  assert.equal(activity.get('sessions'), false);
  assert.equal(activity.get('agents'), true);
  assert.equal(session.closest('.workbench-side-section').hidden, true);
  assert.equal(session.closest('.workbench-side-section').getAttribute('aria-hidden'), 'true');

  await act(async () => render('sessions'));
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
  assert.equal(document.querySelector('[data-view="agents"]'), agent);
  assert.equal(session.querySelector('input'), input);
  assert.equal(input.value, 'unfinished draft');
  assert.equal(session.scrollTop, 47);
  assert.equal(session.querySelector('button').textContent, '1');
  assert.equal(session.closest('.workbench-side-section').hidden, false);
  assert.equal(activity.get('sessions'), true);
  assert.equal(activity.get('agents'), false);
  assert.deepEqual(Object.fromEntries(mounts), { sessions: 1, projects: 1, agents: 1 });
  const sashes = session.closest('.workbench-side-panel-body').querySelectorAll('[role="separator"]');
  assert.equal(sashes.length, 1);

  await act(async () => render('sessions', false));
  assert.equal(activity.get('sessions'), false);
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
  await act(async () => render('sessions', true, [['sessions', 'projects']]));
  assert.equal(document.querySelector('[data-view="agents"]'), null);
  assert.equal(document.querySelector('[data-view="sessions"]'), session);
});

test('a corrupt or missing persisted layout falls back to the defaults', () => {
  assert.deepEqual(normalizeWorkbenchSideViewLayout(null).left, [
    ['sessions'],
    ['agents'],
    ['schedules'],
    ['projects'],
    ['workflows'],
    ['extensions'],
    ['skills'],
    ['studio'],
    ['source-control'],
    ['search'],
    ['webhooks'],
    ['ports'],
  ]);
  assert.deepEqual(normalizeWorkbenchSideViewLayout(null, ['sessions', 'terminal', 'agents']), {
    left: [['sessions'], ['agents']],
    right: [['terminal']],
  });
  // Session surfaces sit beside the pane's project-scoped tools.
  assert.deepEqual(
    normalizeWorkbenchSideViewLayout(null, ['sessions', 'source-control', 'session-diff', 'browser', 'terminal']),
    {
      left: [['sessions'], ['source-control']],
      right: [['session-diff'], ['browser'], ['terminal']],
    }
  );
});
