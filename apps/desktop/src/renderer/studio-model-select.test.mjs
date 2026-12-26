import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'Event', 'MouseEvent', 'KeyboardEvent'],
  actEnvironment: false,
});
globalThis.getComputedStyle = dom.window.getComputedStyle.bind(dom.window);
globalThis.requestAnimationFrame = dom.window.requestAnimationFrame.bind(dom.window);
globalThis.cancelAnimationFrame = dom.window.cancelAnimationFrame.bind(dom.window);
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { createRoot } = await import('react-dom/client');
const { StudioModelSelect } = await import('./studio-model-select.tsx');

const ENTRIES = [
  { lane: 'alpha', laneLabel: 'Alpha', authType: 'oauth', model: 'alpha-1', label: 'Alpha One' },
  { lane: 'alpha', laneLabel: 'Alpha', authType: 'oauth', model: 'alpha-2', label: 'Alpha Two', description: 'Fast' },
  { lane: 'beta', laneLabel: 'Beta', authType: 'api-key', model: 'beta-1', label: 'Beta One', unavailable: 'Off' },
];

const wait = (ms) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
// Well past the hover delay, and the longest a "short" one may take.
const REST = 400;
const click = (node) => act(async () => node.click());
const titles = () => [...document.querySelectorAll('.model-option-row strong')].map((node) => node.textContent);
const hover = (node) => act(async () => node.dispatchEvent(new window.MouseEvent('pointerover', { bubbles: true })));
const pressEscape = () =>
  act(async () =>
    (document.activeElement ?? document.body).dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true })
    )
  );
const catalog = () => document.querySelector('.route-sheet-flyout--model:not(.studio-brand-flyout)');

async function mount(props, rect = { left: 300, right: 588, top: 100, bottom: 132, width: 288, height: 32 }) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const render = (next) =>
    act(async () =>
      root.render(
        React.createElement(StudioModelSelect, {
          entries: ENTRIES,
          lane: 'alpha',
          model: 'alpha-1',
          ariaLabel: 'Model',
          onSelect() {},
          ...props,
          ...next,
        })
      )
    );
  await render();
  host.querySelector('button').getBoundingClientRect = () => rect;
  return {
    render,
    trigger: () => host.querySelector('button'),
    async dispose() {
      await act(async () => root.unmount());
      host.remove();
      document.body.replaceChildren();
    },
  };
}

test('the catalog groups by lane, filters by query, clears, reports no match, and a pick of Auto closes it', async () => {
  const picked = [];
  const view = await mount({ auto: { label: 'Auto', selected: false, onSelect: () => picked.push('auto') } });
  try {
    assert.match(view.trigger().textContent, /Alpha One/);
    await click(view.trigger());
    assert.equal(view.trigger().getAttribute('aria-expanded'), 'true');
    assert.equal(
      document.activeElement,
      catalog().querySelector('.model-search input'),
      'the catalog opens on its search'
    );
    assert.deepEqual(titles(), ['Auto', 'Alpha One', 'Alpha Two', 'Beta One']);
    const headings = [...document.querySelectorAll('.model-group--provider h3')].map((node) => node.textContent);
    assert.deepEqual(headings, ['AlphaAccount', 'BetaAPI key']);
    const checked = [...document.querySelectorAll('.model-option-row[aria-checked="true"]')];
    assert.deepEqual(
      checked.map((node) => node.querySelector('strong').textContent),
      ['Alpha One']
    );
    const beta = [...document.querySelectorAll('.model-option-row')].at(-1);
    assert.equal(beta.disabled, true);
    assert.match(beta.textContent, /Off/);

    const search = document.querySelector('.model-search input');
    const type = (value) =>
      act(async () => {
        search.value = value;
        search.dispatchEvent(new window.Event('input', { bubbles: true }));
      });
    await type('two');
    assert.deepEqual(titles(), ['Alpha Two']);
    await type('zzz');
    assert.deepEqual(titles(), []);
    assert.equal(document.querySelector('.model-empty').textContent, 'No matching models.');
    await click(document.querySelector('[aria-label="Clear picker search"]'));
    assert.equal(search.value, '');
    assert.equal(document.activeElement, search);
    assert.equal(titles().length, 4);

    await click(document.querySelector('.model-option-row'));
    assert.deepEqual(picked, ['auto']);
    assert.equal(catalog(), null, 'a pick closes the catalog');
    assert.equal(view.trigger().getAttribute('aria-expanded'), 'false');
    assert.equal(document.activeElement, view.trigger());
  } finally {
    await view.dispose();
  }
});

test('Escape with the catalog open closes only the catalog, back on its button, before any host sees the key', async () => {
  const seen = [];
  const host = (event) => {
    if (event.key === 'Escape') seen.push('settings window');
  };
  document.addEventListener('keydown', host, true);
  const view = await mount({});
  const onDialogKey = (event) => {
    if (event.key === 'Escape') seen.push('dialog');
  };
  view.trigger().closest('main').addEventListener('keydown', onDialogKey);
  try {
    await click(view.trigger());
    await pressEscape();
    assert.equal(catalog(), null, 'the catalog closes');
    assert.equal(document.activeElement, view.trigger(), 'focus is back on the button');
    assert.deepEqual(seen, [], 'neither the dialog nor the Settings window gets the key');
    await pressEscape();
    assert.deepEqual(seen, ['settings window', 'dialog'], 'the next Escape is theirs');
  } finally {
    document.removeEventListener('keydown', host, true);
    await view.dispose();
  }
});

test('while Auto is chosen the trigger names it and the catalog checks it instead of a model', async () => {
  const view = await mount({
    lane: '',
    model: '',
    auto: { label: 'Auto (last used)', description: 'Uses the generator last used.', selected: true, onSelect() {} },
  });
  try {
    assert.match(view.trigger().textContent, /^Auto \(last used\)$/);
    await click(view.trigger());
    const checked = [...document.querySelectorAll('.model-option-row[aria-checked="true"]')];
    assert.deepEqual(
      checked.map((node) => node.textContent),
      ['Auto (last used)Uses the generator last used.']
    );
  } finally {
    await view.dispose();
  }
});

test('a lane listed without models names its lane once on the trigger', async () => {
  const loading = {
    lane: 'gamma',
    laneLabel: 'Gamma',
    authType: 'oauth',
    model: '',
    label: 'Gamma',
    unavailable: 'Loading models…',
  };
  const view = await mount({ entries: [...ENTRIES, loading], lane: 'gamma', model: '' });
  try {
    assert.equal(view.trigger().textContent, 'Gamma');
  } finally {
    await view.dispose();
  }
});

test('an empty catalog says why, under Auto too, and a search with no match says so instead', async () => {
  const auto = { label: 'Auto', selected: true, onSelect() {} };
  const view = await mount({ entries: [], lane: '', model: '', emptyText: 'Loading models…' });
  try {
    await click(view.trigger());
    assert.equal(document.querySelector('.model-empty').textContent, 'Loading models…');
    await pressEscape();
    await view.render({ auto });
    await click(view.trigger());
    assert.deepEqual(titles(), ['Auto']);
    assert.equal(document.querySelector('.model-empty').textContent, 'Loading models…');
    const search = document.querySelector('.model-search input');
    await act(async () => {
      search.value = 'zzz';
      search.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    assert.equal(document.querySelector('.model-empty').textContent, 'No matching models.');
  } finally {
    await view.dispose();
  }
});

const GATEWAY = { lane: 'gw', laneLabel: 'Gateway', authType: 'api-key' };
const BRANDED = [
  ...ENTRIES.slice(0, 2),
  { ...GATEWAY, model: 'seedance', label: 'Seedance', brand: 'bytedance' },
  { ...GATEWAY, model: 'veo', label: 'Veo', brand: 'google' },
  { ...GATEWAY, model: 'kling-a', label: 'Kling A', brand: 'kling' },
  { ...GATEWAY, model: 'seedance-pro', label: 'Seedance Pro', brand: 'bytedance' },
  { ...GATEWAY, model: 'kling-b', label: 'Kling B', brand: 'kling' },
  { ...GATEWAY, model: 'kling-c', label: 'Kling C', brand: 'kling' },
];
const BRAND_ROWS = ['Alpha One', 'Alpha Two', 'bytedance', 'Veo', 'kling'];
const KLING = ['Kling A', 'Kling B', 'Kling C'];
const brandRow = (name) =>
  [...document.querySelectorAll('.studio-brand-row')].find((row) => row.querySelector('strong').textContent === name);
const titlesIn = (selector) =>
  [...document.querySelectorAll(`${selector} .model-option-row strong`)].map((node) => node.textContent);

test('a lane naming brands lists one row per brand whose models open beside the catalog, and a search lists them all', async () => {
  const picked = [];
  const view = await mount({
    entries: BRANDED,
    lane: 'gw',
    model: 'kling-b',
    onSelect: (entry) => picked.push(entry.model),
  });
  const catalogRows = '.route-sheet-flyout--model:not(.studio-brand-flyout)';
  try {
    await click(view.trigger());
    assert.deepEqual(
      titles(),
      BRAND_ROWS,
      'the lane’s order holds: a brand stands where its first model is listed, a brand of one model is its model’s row'
    );
    assert.equal(brandRow('kling').textContent, 'kling', 'brand rows show the brand name without a model count');
    assert.ok(
      brandRow('kling').querySelector('.route-selection-check'),
      'the brand holding the chosen model is marked'
    );
    assert.equal(brandRow('bytedance').querySelector('.route-selection-check'), null);

    await hover(brandRow('kling'));
    await wait(REST);
    assert.equal(document.querySelector('.studio-brand-flyout h3').textContent, 'kling');
    assert.deepEqual(titlesIn('.studio-brand-flyout'), KLING, 'resting on a brand opens its models');
    assert.deepEqual(titlesIn(catalogRows), BRAND_ROWS, 'the catalog stays beside them');
    await pressEscape();
    await wait(10);
    assert.equal(document.querySelector('.studio-brand-flyout'), null, 'Escape closes the brand first');
    assert.deepEqual(titlesIn(catalogRows), BRAND_ROWS, 'the catalog stays open');
    assert.equal(document.activeElement, brandRow('kling'));

    const search = document.querySelector('.model-search input');
    await act(async () => {
      search.value = 'bytedance';
      search.dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    assert.deepEqual(titles(), ['Seedance', 'Seedance Pro'], 'a search reaches a brand’s models directly');
    await click(document.querySelector('[aria-label="Clear picker search"]'));
    await click(brandRow('bytedance'));
    await click(document.querySelector('.studio-brand-flyout .model-option-row'));
    assert.deepEqual(picked, ['seedance']);
  } finally {
    await view.dispose();
  }
});

test('where no side has room a brand opens its models in the catalog’s place; Escape and Back return to its row', async () => {
  const innerWidth = Object.getOwnPropertyDescriptor(window, 'innerWidth');
  Object.defineProperty(window, 'innerWidth', { configurable: true, value: 300 });
  const view = await mount(
    { entries: BRANDED, lane: 'gw', model: 'kling-b' },
    { left: 10, right: 110, top: 600, bottom: 632, width: 100, height: 32 }
  );
  try {
    await click(view.trigger());
    await click(brandRow('kling'));
    assert.equal(document.querySelector('.studio-brand-flyout'), null);
    assert.deepEqual(titles(), KLING);
    assert.equal(document.activeElement, document.querySelector('.studio-brand-back'));
    await pressEscape();
    assert.deepEqual(titles(), BRAND_ROWS, 'Escape steps back to the brands, not out of the catalog');
    assert.equal(document.activeElement, brandRow('kling'));

    await click(brandRow('kling'));
    await click(document.querySelector('.studio-brand-back'));
    assert.deepEqual(titles(), BRAND_ROWS);
    assert.equal(document.activeElement, brandRow('kling'), 'Back lands on the brand it left');
    await pressEscape();
    assert.equal(catalog(), null, 'with no brand open, Escape closes the catalog');
  } finally {
    await view.dispose();
    if (innerWidth) Object.defineProperty(window, 'innerWidth', innerWidth);
    else delete window.innerWidth;
  }
});
