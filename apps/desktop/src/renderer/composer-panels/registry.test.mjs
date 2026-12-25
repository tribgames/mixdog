import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MouseEvent', 'MutationObserver'],
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = {};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ComposerIslandTabs, useIslandTabs } = await import('../composer-island-state.ts');
const { ELEMENTS } = await import('../composer-layout.ts');
const { ComposerItemSlots } = await import('../composer-zones.tsx');
const { PaneKeyContext } = await import('../pane-key-context.ts');
const { ComposerPanelContent, ComposerPanelFrame } = await import('./host.tsx');
const { COMPOSER_PANELS, panelOf } = await import('./registry.ts');
const h = React.createElement;

/** The open panel of `element` as the composer and its island draw it. */
async function open(t, element, props = {}, { load = true } = {}) {
  const panel = panelOf(element);
  if (load) await COMPOSER_PANELS[panel].module.load();
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  let tabs;
  function Tabs() {
    tabs = useIslandTabs();
    return null;
  }
  const source = { sessionId: 's1', projectPath: '/repo', projectLabel: 'repo', provider: 'p', model: 'm', ...props };
  await act(async () =>
    root.render(
      h(
        PaneKeyContext.Provider,
        { value: 'pane-1' },
        h(
          ComposerItemSlots,
          null,
          h(
            ComposerIslandTabs,
            { scope: 's1' },
            h(Tabs),
            h(ComposerPanelFrame, { panel }),
            h(ComposerPanelContent, source)
          )
        )
      )
    )
  );
  const press = (tab) => act(async () => tabs[1](tab));
  await press(`panel:${element}`);
  return { host, press, tab: () => tabs[0], frame: () => host.querySelector('section') };
}

test('each element has the panel it opens, and what opens a menu or a view of its own has none', () => {
  const opens = Object.fromEntries(ELEMENTS.map((id) => [id, panelOf(id)]).filter(([, panel]) => panel));
  assert.deepEqual(opens, {
    outputs: 'outputs',
    time: 'time',
    others: 'others',
    schedule: 'schedule',
    studio: 'studio',
    project: 'project',
    pull: 'pull',
    usage: 'usage',
    context: 'context',
    tokens: 'usage',
    speed: 'usage',
    cache: 'usage',
    cost: 'usage',
  });
  assert.equal(panelOf('usage:claude'), 'usage');
  assert.equal(panelOf('toString'), null);
  assert.deepEqual(new Set(Object.values(opens)), new Set(Object.keys(COMPOSER_PANELS)), 'no panel is out of reach');
});

test('every panel loads from a file of its own and shows its title and its close', async (t) => {
  const kinds = new Set();
  for (const [id, { title, module }] of Object.entries(COMPOSER_PANELS)) {
    kinds.add((await module.load()).default);
    const { frame, tab, host } = await open(t, id);
    assert.equal(frame().getAttribute('aria-label'), title());
    assert.equal(frame().querySelector('.composer-island-tab').textContent, title(), id);
    await act(async () => host.querySelector('.composer-island-close').click());
    assert.equal(tab(), '', id);
    assert.equal(frame().childElementCount, 0, id);
  }
  assert.equal(kinds.size, Object.keys(COMPOSER_PANELS).length);
});

test('a panel is given the element, the conversation or new task, the project, the pane and the model in use', async (t) => {
  const { module } = COMPOSER_PANELS.usage;
  const { default: Panel, ...rest } = await module.load();
  const given = [];
  t.mock.method(module, 'peek', () => shown);
  const shown = {
    ...rest,
    default(props) {
      given.push(props);
      return h(Panel, props);
    },
  };
  const { press, tab } = await open(t, 'usage:claude', { sessionId: '', account: 'a1' });
  const { close, ...props } = given.at(-1);
  assert.deepEqual(props, {
    element: 'usage:claude',
    sessionId: '',
    projectPath: '/repo',
    projectLabel: 'repo',
    leafId: 'pane-1',
    inUse: { provider: 'p', model: 'm', account: 'a1' },
    readOnly: false,
  });
  await press('panel:cost');
  assert.equal(given.at(-1).element, 'cost', 'the same panel goes on for another element of it');
  await act(async () => close());
  assert.equal(tab(), '');
});

test('a panel that cannot be drawn says so in its frame and closes', async (t) => {
  t.mock.method(console, 'error', () => undefined);
  t.mock.method(COMPOSER_PANELS.time.module, 'peek', () => broken);
  const broken = {
    default() {
      throw new Error('broken');
    },
  };
  const { frame, host, tab } = await open(t, 'time');
  assert.match(frame().textContent, /Working time could not be loaded\./);
  await act(async () => host.querySelector('.composer-island-close').click());
  assert.equal(tab(), '');
});
