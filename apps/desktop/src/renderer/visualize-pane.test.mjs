import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { openTabMenu, pickTabMenu, pressTabMenuKey, tabMenuItems } from './test-support/tab-menu.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window', 'KeyboardEvent', 'WheelEvent', 'MouseEvent'],
  actEnvironment: false,
});
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.scrollIntoView = () => {};
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
window.mixdogDesktop = { visualizeCommand: async () => ({}) };

const { VisualizePane, visualizePaneTitle, visualizeKeptTabs, VISUALIZE_KEPT_TABS, VISUALIZE_REST_MS } = await import(
  './VisualizePane.tsx'
);
const { applyVisualizeEvent, releaseVisualizeSession, resetVisualizePanelMemory } = await import(
  './visualize-store.ts'
);
const { addVisualizePin, requestVisualizePinOpen, resetVisualizeFeedback } = await import(
  './visualize-feedback-store.ts'
);
const { IDLE_RELEASE_MS } = await import('../main/browser/tab-policy.ts');
const { VISUALIZE_UNSEEN_MS } = await import('./visualize-live-frames.ts');
const { readZoomBarVisible, setZoomBarVisible } = await import('./zoom-bar-pref.ts');
const { BrowserZoomPill } = await import('./BrowserZoomPill.tsx');

const image = (label, extra = {}) => ({ kind: 'image', label, target: `docs/${label}`, url: `x://${label}`, ...extra });
const putTab = (tab, extra = {}) =>
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab], active: tab.id, ...extra } });

async function mount() {
  const root = createRoot(document.getElementById('root'));
  await act(async () =>
    root.render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }))
  );
  return root;
}
const click = (element) => act(async () => element.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
const openMenu = async () => {
  await click(document.querySelector('button[aria-label="More actions"]'));
  return [...document.querySelectorAll('.dock-header-menu button')];
};
const percent = () => document.querySelector('.browser-zoom-percent span')?.textContent;
const layer = () => document.querySelector('.visualize-zoom-layer');
const key = (k) =>
  act(async () =>
    document.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: k, ctrlKey: true, bubbles: true, cancelable: true })
    )
  );

test('the header keeps only Comment and the external open outside; Versions and toggles live in ⋯', async () => {
  setZoomBarVisible(true);
  putTab(
    {
      id: 't1',
      label: 'a.html',
      revision: 0,
      panes: [{ kind: 'html', label: 'a.html', target: 'a.html', url: 'http://127.0.0.1:1/a.html' }],
      versions: [
        { n: 1, at: 1 },
        { n: 2, at: 2 },
      ],
    },
    { history: [] }
  );
  const launched = [];
  const browsed = [];
  window.mixdogDesktop.visualizeOpenFile = async (...args) => void launched.push(args);
  window.mixdogDesktop.openExternal = async (url) => void browsed.push(url);
  const root = await mount();
  try {
    const header = document.querySelector('.session-diff-header');
    const inline = [...header.querySelectorAll('.dock-header-controls button')]
      .map((button) => button.getAttribute('aria-label'))
      .filter((label) => label && !['Close panel', 'More actions'].includes(label));
    assert.deepEqual(inline, ['Comment', 'Open in default app']);
    const external = header.querySelector('.dock-header-external');
    assert.equal(external.disabled, false, 'a file’s page has an outside');
    await click(external);
    assert.deepEqual(launched, [['s1', 't1', 0]], 'the source file goes through the file launch');
    assert.deepEqual(browsed, [], 'the internal page address never reaches the system browser');
    const menu = await openMenu();
    const byLabel = (label) => menu.find((item) => item.textContent.includes(label));
    assert.equal(byLabel('Versions')?.getAttribute('aria-haspopup'), 'menu', 'Versions is a ⋯ submenu');
    for (const label of ['Source', 'Zoom bar']) {
      assert.equal(byLabel(label)?.getAttribute('role'), 'menuitemcheckbox', label);
    }
    assert.equal(byLabel('All visuals'), undefined, 'old history list toggle is omitted');
    assert.equal(document.querySelector('.visualize-history'), null, 'old history list never renders');
    assert.equal(byLabel('Zoom bar').getAttribute('aria-checked'), 'true');
    assert.equal(
      menu.some((item) => /network/i.test(item.textContent)),
      false,
      'no network toggle'
    );
  } finally {
    await act(async () => root.unmount());
    delete window.mixdogDesktop.visualizeOpenFile;
    delete window.mixdogDesktop.openExternal;
  }
});

test('the notice of Comment mode names no key on a touch screen, and goes with the mode and with the panel', async (t) => {
  let touch = false;
  window.matchMedia = (query) => ({ matches: touch && query === '(pointer: coarse)', addEventListener() {} });
  t.after(() => delete window.matchMedia);
  const notices = new Map();
  const shown = (event) => notices.set(event.detail.id, event.detail.text);
  const gone = (event) => notices.delete(event.detail);
  window.addEventListener('mixdog:desktop-toast', shown);
  window.addEventListener('mixdog:desktop-toast-dismiss', gone);
  t.after(() => {
    window.removeEventListener('mixdog:desktop-toast', shown);
    window.removeEventListener('mixdog:desktop-toast-dismiss', gone);
  });
  putTab({
    id: 't-notice',
    label: 'a.html',
    revision: 0,
    panes: [{ kind: 'html', label: 'a.html', target: 'a.html', url: 'http://127.0.0.1:1/a.html' }],
  });
  const seen = 'mixdog:visualize-comment-hint-seen';
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const toggle = () => click(document.querySelector('button[aria-label="Comment"]'));
  window.localStorage.removeItem(seen);
  await toggle();
  assert.deepEqual([...notices.values()], ['Click element · Drag area · Alt↑ Parent element · Esc End comments']);
  await toggle();
  assert.deepEqual([...notices.values()], [], 'gone with the mode');

  touch = true;
  window.localStorage.removeItem(seen);
  await toggle();
  assert.deepEqual([...notices.values()], ['Tap element · Drag area']);
  await act(async () =>
    root.render(React.createElement(VisualizePane, { sessionId: 's1', active: false, onClose() {} }))
  );
  assert.deepEqual([...notices.values()], [], 'gone with the panel');
});

test('a pasted (inline) visualization has no file outside: its external open is dimmed', async (t) => {
  // The inline renderer reads the page theme.
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  t.after(() => delete globalThis.getComputedStyle);
  putTab({
    id: 't-inline',
    label: 'flow',
    revision: 0,
    panes: [{ kind: 'inline', label: 'flow', target: 'flow', url: '', inline: { kind: 'svg', source: '<svg/>' } }],
  });
  const root = await mount();
  try {
    const external = document.querySelector('.visualize-pane .dock-header-external');
    assert.equal(external.disabled, true);
    assert.equal(external.getAttribute('aria-label'), 'Open externally — no file');
  } finally {
    await act(async () => root.unmount());
  }
});

test('a panel without a tab says whether its tabs are on their way, could not be read, or there are none', async () => {
  releaseVisualizeSession('s1');
  resetVisualizePanelMemory();
  const reads = [];
  window.mixdogDesktop.onVisualizeChanged = () => () => {};
  window.mixdogDesktop.visualizeState = () => new Promise((resolve, reject) => reads.push({ resolve, reject }));
  const line = () => document.querySelector('.visualize-pane .visualize-empty')?.textContent;
  const root = await mount();
  try {
    assert.equal(line(), 'Loading…');
    await act(async () => reads[0].reject(new Error('offline')));
    assert.equal(line(), 'Failed to load pageRetry');
    await click(document.querySelector('.visualize-pane .visualize-empty button'));
    assert.equal(line(), 'Loading…');
    await act(async () => reads[1].resolve([]));
    assert.equal(line(), 'Results the agent shows will appear here.');
  } finally {
    await act(async () => root.unmount());
    resetVisualizePanelMemory();
    delete window.mixdogDesktop.onVisualizeChanged;
    delete window.mixdogDesktop.visualizeState;
  }
});

test('split view has no filename strip; the cell tooltip carries the name and a vN marker', async () => {
  putTab({
    id: 't2',
    label: 'compare',
    revision: 0,
    compare: true,
    panes: [image('a.png', { version: 2 }), image('b.png')],
  });
  const root = await mount();
  try {
    assert.equal(document.querySelector('.visualize-pane-label'), null);
    const cells = [...document.querySelectorAll('.visualize-pane-cell')];
    assert.equal(cells[0].title, 'v2 · a.png\ndocs/a.png');
    assert.equal(cells[1].title, 'Live · b.png\ndocs/b.png');
    assert.equal(visualizePaneTitle({ compare: false, panes: [] }, image('c.png')), 'c.png\ndocs/c.png');
  } finally {
    await act(async () => root.unmount());
  }
});

async function withZoomImagePane(run) {
  setZoomBarVisible(true);
  putTab({ id: 't3', label: 'p.png', revision: 0, panes: [image('p.png')] });
  const root = await mount();
  try {
    await run();
  } finally {
    setZoomBarVisible(true);
    await act(async () => root.unmount());
  }
}

test('the Visualize pill scales the content; an image layer grows with the scale', async () => {
  await withZoomImagePane(async () => {
    assert.equal(percent(), '100%');
    assert.equal(layer().style.width, '');
    await click(document.querySelector('[aria-label="Zoom in"]'));
    assert.equal(percent(), '125%');
    assert.equal(layer().style.width, '125%');
    assert.equal(layer().style.height, '125%');
    assert.equal(layer().style.transform, '');

    await click(document.querySelector('.browser-zoom-percent'));
    const entries = [...document.querySelectorAll('[role="menuitemradio"]')].map((item) => item.textContent);
    // 100% is the fit itself, so it is not listed a second time.
    assert.deepEqual(entries, ['Fit to window', '50%', '150%', '200%']);
    await click(document.querySelectorAll('[role="menuitemradio"]')[3]);
    assert.equal(percent(), '200%');
  });
});

test('Ctrl+- steps the Visualize zoom down and Ctrl+0 resets it', async () => {
  await withZoomImagePane(async () => {
    await act(async () => document.querySelector('.visualize-pane').dispatchEvent(new window.Event('pointerenter')));
    await key('=');
    await key('=');
    assert.equal(percent(), '150%');
    await key('-');
    assert.equal(percent(), '125%');
    await key('0');
    assert.equal(percent(), '100%');
    assert.equal(layer().style.width, '');
  });
});

test('Ctrl+wheel over the Visualize pane zooms it', async () => {
  await withZoomImagePane(async () => {
    const wheel = new window.WheelEvent('wheel', { deltaY: -40, ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => document.querySelector('.visualize-pane').dispatchEvent(wheel));
    assert.equal(wheel.defaultPrevented, true);
    assert.ok(Number.parseInt(percent(), 10) > 100);
  });
});

test('a reload of the same tab’s files keeps the zoom; another tab starts again at 100%', async () => {
  await withZoomImagePane(async () => {
    await click(document.querySelector('[aria-label="Zoom in"]'));
    const zoomed = percent();
    assert.notEqual(zoomed, '100%');
    putTab({ id: 't3', label: 'p.png', revision: 1, panes: [image('p.png')] });
    await act(async () => {});
    assert.equal(percent(), zoomed);
    putTab({ id: 't4', label: 'q.png', revision: 0, panes: [image('q.png')] });
    await act(async () => {});
    assert.equal(percent(), '100%');
  });
});

test('the ⋯ zoom bar toggle hides the pill and the zoom keys keep working', async () => {
  await withZoomImagePane(async () => {
    const zoomItem = (await openMenu()).find((item) => item.textContent.includes('Zoom bar'));
    await click(zoomItem);
    assert.equal(readZoomBarVisible(), false);
    assert.equal(document.querySelector('.browser-zoom-pill'), null);
    await key('=');
    assert.equal(layer().style.width, '125%');
    const shown = (await openMenu()).find((item) => item.textContent.includes('Zoom bar'));
    assert.equal(shown.getAttribute('aria-checked'), 'false');
    await click(shown);
    assert.equal(percent(), '125%');
  });
});

test('pages and documents zoom in at the pane’s layout width and zoom out laid out at 1/scale', async () => {
  const { visualizeZoomStyle } = await import('./visualize-zoom.ts');
  assert.equal(visualizeZoomStyle(1, 'html'), undefined);
  const placed = { position: 'absolute', top: 0, left: 0 };
  // In: the layout width stays the pane's (no reflow), the drawing grows and scrolls sideways.
  assert.deepEqual(visualizeZoomStyle(2, 'html'), { width: '100%', height: '50%', transform: 'scale(2)' });
  assert.deepEqual(visualizeZoomStyle(0.5, 'pdf'), {
    ...placed,
    width: '200%',
    height: '200%',
    transform: 'scale(0.5)',
  });
  // An image also scales its own drawn size, so one smaller than the pane zooms too.
  assert.deepEqual(visualizeZoomStyle(1.5, 'image'), {
    width: '150%',
    height: '150%',
    margin: 'auto',
    '--visualize-zoom': 1.5,
  });
});

test('zoom gestures made inside a pane frame (a page, a PDF) zoom the panel they land on', async () => {
  setZoomBarVisible(true);
  putTab({
    id: 't5',
    label: 'page.html',
    revision: 0,
    panes: [{ kind: 'html', label: 'page.html', target: 'page.html', url: 'http://127.0.0.1:1/tok/page.html' }],
  });
  const root = await mount();
  const frame = document.querySelector('.visualize-pane-content iframe');
  const gesture = (input, point) => act(async () => applyVisualizeEvent({ sessionId: '', zoom: input, point }));
  // jsdom has no layout: the point hits the frame, or something else.
  let hit = frame;
  document.elementFromPoint = () => hit;
  try {
    assert.equal(percent(), '100%');
    // Ctrl+wheel in the frame comes with where it happened.
    await gesture('in', { x: 5, y: 5 });
    assert.equal(percent(), '125%');
    await gesture('out', { x: 5, y: 5 });
    await gesture('out', { x: 5, y: 5 });
    assert.equal(percent(), '75%');
    // A wheel elsewhere in the window is not this panel's.
    hit = document.body;
    await gesture('in', { x: 900, y: 5 });
    assert.equal(percent(), '75%');
    // A key has no point: the panel holding focus takes it (the frame is the
    // active element while the page inside has focus), another focus does not.
    await gesture('in');
    assert.equal(percent(), '75%');
    frame.setAttribute('tabindex', '0');
    await act(async () => frame.focus());
    await gesture('in');
    assert.equal(percent(), '100%');
    await gesture('in');
    await gesture('reset');
    assert.equal(percent(), '100%');
  } finally {
    delete document.elementFromPoint;
    await act(async () => root.unmount());
  }
});

async function withZoomTargets(run) {
  const { ZoomFrame } = await import('./ZoomFrame.tsx');
  setZoomBarVisible(true);
  putTab({ id: 't6', label: 'p.png', revision: 0, panes: [image('p.png')] });
  const host = document.getElementById('root');
  host.innerHTML = '<div id="editor"></div><div id="viz"></div>';
  const editorRoot = createRoot(host.querySelector('#editor'));
  const vizRoot = createRoot(host.querySelector('#viz'));
  await act(async () => {
    editorRoot.render(
      React.createElement(ZoomFrame, { ready: true, scrollerClassName: 'editor-pane-preview' }, () =>
        React.createElement('div', null, 'preview')
      )
    );
    vizRoot.render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }));
  });
  const hover = (element, over) =>
    act(async () => {
      element.dispatchEvent(new window.Event(over ? 'pointerenter' : 'pointerleave'));
    });
  const keyEvent = () =>
    new window.KeyboardEvent('keydown', { key: '=', ctrlKey: true, bubbles: true, cancelable: true });
  try {
    await run({
      editorPercent: () => host.querySelector('#editor .browser-zoom-percent span')?.textContent,
      vizPercent: () => host.querySelector('#viz .browser-zoom-percent span')?.textContent,
      hover,
      keyEvent,
      press: (event = keyEvent()) => act(async () => host.ownerDocument.dispatchEvent(event)),
      panel: host.querySelector('#viz .visualize-pane'),
      frame: host.querySelector('#editor .editor-zoom-frame'),
    });
  } finally {
    await act(async () => {
      editorRoot.unmount();
      vizRoot.unmount();
    });
    host.innerHTML = '';
  }
}

test('a zoom key goes to the focused editor preview, not to a hovered Visualize panel', async () => {
  await withZoomTargets(async ({ editorPercent, vizPercent, hover, press, panel, frame }) => {
    assert.equal(editorPercent(), '100%');
    assert.equal(vizPercent(), '100%');
    await act(async () => frame.focus());
    assert.equal(document.activeElement, frame);
    await hover(panel, true);
    await press();
    assert.equal(editorPercent(), '125%');
    assert.equal(vizPercent(), '100%');
  });
});

test('a zoom key goes to the focused Visualize pane, not to a hovered editor preview', async () => {
  await withZoomTargets(async ({ editorPercent, vizPercent, hover, press, panel }) => {
    const tab = panel.querySelector('.visualize-pane-content');
    tab.setAttribute('tabindex', '0');
    await act(async () => tab.focus());
    await hover(panel, false);
    await press();
    assert.equal(vizPercent(), '125%');
    assert.equal(editorPercent(), '100%');
  });
});

test('with no focus anywhere, hover decides which panel a zoom key goes to', async () => {
  await withZoomTargets(async ({ editorPercent, vizPercent, hover, press, panel }) => {
    await act(async () => document.activeElement.blur());
    await hover(panel, true);
    await press();
    assert.equal(vizPercent(), '125%');
    assert.equal(editorPercent(), '100%');
  });
});

test('a zoom key someone already handled is left alone', async () => {
  await withZoomTargets(async ({ editorPercent, vizPercent, hover, press, keyEvent, panel }) => {
    await act(async () => document.activeElement.blur());
    await hover(panel, true);
    const handled = keyEvent();
    handled.preventDefault();
    await press(handled);
    assert.equal(vizPercent(), '100%');
    assert.equal(editorPercent(), '100%');
  });
});

test('Ctrl+wheel scales by the wheel delta and keeps the point under the pointer fixed', async () => {
  const { wheelZoomScale, anchoredScroll } = await import('./zoom-range.ts');
  setZoomBarVisible(true);
  putTab({ id: 't7', label: 'p.png', revision: 0, panes: [image('p.png')] });
  const root = await mount();
  const content = document.querySelector('.visualize-pane-content');
  // jsdom has no layout: a 400×300 viewport at (100, 50) with a scrollable offset.
  const scroll = { left: 0, top: 0 };
  Object.defineProperties(content, {
    clientWidth: { value: 400, configurable: true },
    clientHeight: { value: 300, configurable: true },
    scrollLeft: { get: () => scroll.left, set: (value) => (scroll.left = value), configurable: true },
    scrollTop: { get: () => scroll.top, set: (value) => (scroll.top = value), configurable: true },
  });
  content.getBoundingClientRect = () => ({ left: 100, top: 50, right: 500, bottom: 350, width: 400, height: 300 });
  try {
    const wheel = new window.WheelEvent('wheel', {
      deltaY: -40,
      ctrlKey: true,
      clientX: 300,
      clientY: 150,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => content.dispatchEvent(wheel));
    // The editor's exponential step (not a 25% notch), rounded like its pill.
    const next = Math.round(wheelZoomScale(1, -40, 0, 300) * 100) / 100;
    assert.equal(next, 1.49);
    assert.equal(percent(), '149%');
    // The point 200px/100px into the viewport stays put: (scroll + p) * ratio - p.
    assert.ok(Math.abs(scroll.left - anchoredScroll(0, 200, next)) < 1e-9);
    assert.ok(Math.abs(scroll.top - anchoredScroll(0, 100, next)) < 1e-9);
    assert.ok(scroll.left > 0);

    // Keys anchor at the centre of the pane (the pointer is over it).
    await act(async () => document.querySelector('.visualize-pane').dispatchEvent(new window.Event('pointerenter')));
    await key('0');
    scroll.left = 0;
    scroll.top = 0;
    await key('=');
    assert.equal(percent(), '125%');
    assert.ok(Math.abs(scroll.left - anchoredScroll(0, 200, 1.25)) < 1e-9);
  } finally {
    await act(async () => root.unmount());
  }
});

test('a PDF or Office viewer zooms itself: its frame is never scaled and the pill leaves it alone', async () => {
  setZoomBarVisible(true);
  const pdf = { kind: 'pdf', label: 'a.pdf', target: 'a.pdf', url: 'mixdog-media://preview/tok/a.pdf' };
  const office = { kind: 'document', label: 'b.docx', target: 'b.docx', url: 'mixdog-media://preview/tok/b.pdf' };
  putTab({ id: 't8', label: 'a.pdf', revision: 0, panes: [pdf] });
  let root = await mount();
  try {
    const panel = document.querySelector('.visualize-pane');
    assert.ok(panel.querySelector('iframe.visualize-document-frame'));
    assert.equal(document.querySelector('.browser-zoom-pill'), null);
    // Zoom keys and Ctrl+wheel over the panel are the viewer's own.
    await act(async () => panel.dispatchEvent(new window.Event('pointerenter')));
    await key('=');
    await key('=');
    const wheel = new window.WheelEvent('wheel', { deltaY: -40, ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => layer().dispatchEvent(wheel));
    assert.equal(wheel.defaultPrevented, false);
    assert.equal(layer().style.transform, '');
    assert.equal(layer().style.width, '');
  } finally {
    await act(async () => root.unmount());
  }
  // Beside a page, the page zooms as before and the Office viewer stays unscaled.
  putTab({
    id: 't8s',
    label: 'split',
    revision: 0,
    panes: [{ kind: 'html', label: 'a.html', target: 'a.html', url: 'http://127.0.0.1:1/tok/a.html' }, office],
  });
  root = await mount();
  try {
    await click(document.querySelector('[aria-label="Zoom in"]'));
    assert.equal(percent(), '125%');
    const [pageLayer, officeLayer] = document.querySelectorAll('.visualize-zoom-layer');
    assert.equal(pageLayer.style.transform, 'scale(1.25)');
    assert.ok(officeLayer.querySelector('iframe.visualize-document-frame'));
    assert.equal(officeLayer.style.transform, '');
    // The Office pane shown alone: the pill keeps its view switch and offers no zoom.
    await click(document.querySelector('.visualize-view-pick[data-pane="1"]'));
    assert.ok(document.querySelector('.browser-zoom-pill [aria-label="Side by side"]'));
    assert.equal(document.querySelector('[aria-label="Zoom in"]'), null);
    assert.equal(document.querySelector('.browser-zoom-percent'), null);
    await click(document.querySelector('.visualize-view-pick[data-pane="0"]'));
    assert.ok(document.querySelector('[aria-label="Zoom in"]'));
  } finally {
    await act(async () => root.unmount());
  }
});

async function withPageBesideViewer(run) {
  setZoomBarVisible(true);
  const page = { kind: 'html', label: 'a.html', target: 'a.html', url: 'http://127.0.0.1:1/tok/a.html' };
  const pdf = { kind: 'pdf', label: 'b.pdf', target: 'b.pdf', url: 'mixdog-media://preview/tok/b.pdf' };
  putTab({ id: 't8v', label: 'split', revision: 0, panes: [page, pdf] });
  const root = await mount();
  const [pageContent, viewerContent] = document.querySelectorAll('.visualize-pane-content');
  const pageFrame = pageContent.querySelector('iframe');
  pageFrame.setAttribute('tabindex', '0');
  const viewerFrame = viewerContent.querySelector('iframe.visualize-document-frame');
  const hover = (element, over) =>
    act(async () => element.dispatchEvent(new window.Event(over ? 'pointerenter' : 'pointerleave')));
  const gesture = (input, point) => act(async () => applyVisualizeEvent({ sessionId: '', zoom: input, point }));
  try {
    await run({ pageContent, viewerContent, pageFrame, viewerFrame, hover, gesture });
  } finally {
    delete document.elementFromPoint;
    await act(async () => root.unmount());
  }
}

test('a forwarded Ctrl+wheel over the document viewer beside a page zooms neither pane', async () => {
  await withPageBesideViewer(async ({ pageFrame, viewerFrame, gesture }) => {
    let hit = viewerFrame;
    document.elementFromPoint = () => hit;
    await gesture('in', { x: 600, y: 5 });
    assert.equal(percent(), '100%');
    // Not even while the page beside it holds focus.
    await act(async () => pageFrame.focus());
    await gesture('in', { x: 600, y: 5 });
    assert.equal(percent(), '100%');
    hit = pageFrame;
    await gesture('in', { x: 5, y: 5 });
    assert.equal(percent(), '125%');
  });
});

test('a zoom key goes to the focused page beside a document viewer; the viewer under the pointer keeps it only from an unfocused window', async () => {
  await withPageBesideViewer(async ({ pageFrame, viewerFrame, hover }) => {
    const over = (element) =>
      act(async () => element.dispatchEvent(new window.Event('pointerover', { bubbles: true })));
    await hover(document.querySelector('.visualize-pane'), true);
    await act(async () => document.activeElement.blur());
    await over(viewerFrame);
    const event = new window.KeyboardEvent('keydown', { key: '=', ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => document.dispatchEvent(event));
    assert.equal(event.defaultPrevented, true, 'the key is the viewer’s, not the window’s UI scale');
    assert.equal(percent(), '100%');
    // The pointer left the window from inside the viewer and came back over the page: the viewer no longer holds keys.
    await over(pageFrame);
    await key('=');
    assert.equal(percent(), '125%');
    // With the page focused, its key is its own even while the pointer rests on the viewer.
    await over(viewerFrame);
    await act(async () => pageFrame.focus());
    await key('=');
    assert.equal(percent(), '150%');
  });
});

test('a zoom key over a document viewer shown alone is not the window’s UI scale', async () => {
  const { zoomTargetClaimsKey } = await import('./zoom-target.ts');
  setZoomBarVisible(true);
  putTab({
    id: 't8a',
    label: 'a.pdf',
    revision: 0,
    panes: [{ kind: 'pdf', label: 'a.pdf', target: 'a.pdf', url: 'mixdog-media://preview/tok/a.pdf' }],
  });
  const root = await mount();
  try {
    const content = document.querySelector('.visualize-pane-content');
    assert.equal(zoomTargetClaimsKey(), false);
    const frame = content.querySelector('iframe.visualize-document-frame');
    await act(async () => frame.dispatchEvent(new window.Event('pointerover', { bubbles: true })));
    assert.equal(zoomTargetClaimsKey(), true);
    const event = new window.KeyboardEvent('keydown', { key: '-', ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => document.dispatchEvent(event));
    assert.equal(event.defaultPrevented, true);
    await act(async () => content.dispatchEvent(new window.Event('pointerleave')));
    assert.equal(zoomTargetClaimsKey(), false);
  } finally {
    await act(async () => root.unmount());
  }
});

test('the panel holds no blocking wheel listener while the pointer is over a pane frame', async () => {
  setZoomBarVisible(true);
  putTab({
    id: 't9',
    label: 'page.html',
    revision: 0,
    panes: [{ kind: 'html', label: 'page.html', target: 'page.html', url: 'http://127.0.0.1:1/tok/page.html' }],
  });
  const root = await mount();
  const panel = document.querySelector('.visualize-pane');
  const frame = panel.querySelector('.visualize-pane-content iframe');
  const content = panel.querySelector('.visualize-pane-content');
  const over = (element) => act(async () => element.dispatchEvent(new window.Event('pointerover', { bubbles: true })));
  // Whether Ctrl+wheel on the panel's own content is still taken (zoomed).
  const zoomWheel = async () => {
    const wheel = new window.WheelEvent('wheel', { deltaY: -40, ctrlKey: true, bubbles: true, cancelable: true });
    await act(async () => content.dispatchEvent(wheel));
    return wheel.defaultPrevented;
  };
  try {
    assert.equal(await zoomWheel(), true);
    // Over the page frame the wheel is the frame's own: nothing holds it.
    await over(frame);
    assert.equal(await zoomWheel(), false);
    // Back over the panel's own content, Ctrl+wheel zooms there.
    await over(content);
    assert.equal(await zoomWheel(), true);
  } finally {
    await act(async () => root.unmount());
  }
});

test('every split cell has an enlarge button that shows it alone; it is a phone-only, 44px silver target', async () => {
  putTab({
    id: 't9',
    label: 'split',
    revision: 0,
    panes: [
      { kind: 'html', label: 'a.html', target: 'a.html', url: 'http://127.0.0.1:1/a.html' },
      { kind: 'video', label: 'b.mp4', target: 'b.mp4', url: 'http://127.0.0.1:1/b.mp4' },
      image('c.png'),
    ],
  });
  const root = await mount();
  try {
    const buttons = document.querySelectorAll('.visualize-pane-cell > .visualize-pane-enlarge');
    assert.equal(buttons.length, 3);
    await act(async () => buttons[1].click());
    assert.ok(document.querySelector('.visualize-body.is-solo'));
    assert.ok(document.querySelector('.visualize-pane-cell.is-solo[data-visualize-pane="1"]'));
    assert.equal(document.querySelectorAll('.visualize-pane-enlarge').length, 0, 'alone, no enlarge button');
    assert.ok(document.querySelector('.browser-zoom-pill'), 'the pill steps between cells and goes back');
  } finally {
    await act(async () => root.unmount());
  }
});

test('a split tab leads the zoom pill with its view switch: side by side, then one number per pane', async () => {
  putTab({
    id: 't10',
    label: 'split',
    revision: 0,
    panes: [image('a.png'), image('b.png'), image('c.png')],
  });
  const root = await mount();
  const picks = () => [...document.querySelectorAll('.browser-zoom-pill .visualize-view-pick')];
  const pressed = () => picks().map((button) => button.getAttribute('aria-pressed'));
  try {
    assert.deepEqual(
      picks().map((button) => button.textContent),
      ['', '1', '2', '3']
    );
    assert.deepEqual(pressed(), ['true', 'false', 'false', 'false'], 'the split reads pressed');
    assert.equal(picks()[2].dataset.tooltip, '2 · b.png');
    await act(async () => picks()[2].click());
    assert.ok(document.querySelector('.visualize-pane-cell.is-solo[data-visualize-pane="1"]'));
    assert.deepEqual(pressed(), ['false', 'false', 'true', 'false']);
    await act(async () => picks()[0].click());
    assert.equal(document.querySelector('.visualize-body.is-solo'), null, 'side by side again');
    assert.deepEqual(pressed(), ['true', 'false', 'false', 'false']);
  } finally {
    await act(async () => root.unmount());
  }
});

test('a one-pane tab has no view switch', async () => {
  putTab({ id: 't11', label: 'one', revision: 0, panes: [image('a.png')] });
  const root = await mount();
  try {
    assert.equal(document.querySelectorAll('.visualize-view-pick').length, 0);
  } finally {
    await act(async () => root.unmount());
  }
});

const htmlPane = { kind: 'html', label: 'a.html', target: 'a.html', url: 'http://127.0.0.1:1/tok/a.html' };
const frames = () => [...document.querySelectorAll('.visualize-pane-cell iframe')];
const fromFrame = (frame, data) =>
  act(async () =>
    window.dispatchEvent(
      new window.MessageEvent('message', { data: { __mixdogVisualize: 1, ...data }, source: frame.contentWindow })
    )
  );
const wait = (ms) => act(async () => new Promise((resolve) => setTimeout(resolve, ms)));
/** The pane's timeouts wait for the clock this returns. */
function holdTimers(t) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  return async (ms) => {
    for (let at = 0; at < ms; at += 10) await act(async () => t.mock.timers.tick(10));
  };
}

test('a reload loads into a hidden second frame and swaps in once loaded, with no remount', async () => {
  const sent = [];
  const prevCommand = window.mixdogDesktop.visualizeCommand;
  window.mixdogDesktop.visualizeCommand = async (command) => {
    sent.push(command);
    return {};
  };
  putTab({ id: 'b1', label: 'a.html', revision: 0, panes: [htmlPane] });
  const root = await mount();
  try {
    const [shown] = frames();
    assert.ok(shown);
    await act(async () => shown.dispatchEvent(new window.Event('load')));
    assert.deepEqual(
      sent.filter((c) => c.action === 'ready'),
      [{ sessionId: 's1', tabId: 'b1', action: 'ready', revision: 0 }]
    );
    const cell = document.querySelector('.visualize-pane-cell');
    // The file changed: same URL, newer revision.
    await act(async () => putTab({ id: 'b1', label: 'a.html', revision: 1, panes: [htmlPane] }));
    assert.equal(document.querySelector('.visualize-pane-cell'), cell, 'the cell survives the reload');
    assert.equal(frames().length, 2);
    assert.equal(frames()[0], shown, 'the old frame stays first and visible');
    assert.equal(shown.classList.contains('visualize-frame-pending'), false);
    const pending = frames()[1];
    assert.ok(pending.classList.contains('visualize-frame-pending'));
    assert.equal(pending.getAttribute('aria-hidden'), 'true');
    // Not swapped until the new document has loaded; no ready IPC for revision 1 yet.
    await wait(20);
    assert.equal(frames().length, 2);
    assert.equal(sent.filter((c) => c.action === 'ready').length, 1);
    await act(async () => pending.dispatchEvent(new window.Event('load')));
    assert.equal(frames().length, 1);
    assert.equal(frames()[0], pending, 'the loaded frame itself is shown (no second load)');
    assert.equal(pending.classList.contains('visualize-frame-pending'), false);
    assert.deepEqual(
      sent.filter((c) => c.action === 'ready'),
      [
        { sessionId: 's1', tabId: 'b1', action: 'ready', revision: 0 },
        { sessionId: 's1', tabId: 'b1', action: 'ready', revision: 1 },
      ]
    );
  } finally {
    window.mixdogDesktop.visualizeCommand = prevCommand;
    await act(async () => root.unmount());
  }
});

test('an endless-subresource page that never fires load still reports ready and swaps on page ready (finding 1)', async () => {
  const sent = [];
  const prevCommand = window.mixdogDesktop.visualizeCommand;
  window.mixdogDesktop.visualizeCommand = async (command) => {
    sent.push(command);
    return {};
  };
  putTab({ id: 'e1', label: 'mjpeg.html', revision: 0, panes: [htmlPane] });
  const root = await mount();
  try {
    const [shown] = frames();
    // Never fires iframe load; page script announces DOMContentLoaded readiness via postMessage.
    await fromFrame(shown, { type: 'ready' });
    assert.deepEqual(
      sent.filter((c) => c.action === 'ready'),
      [{ sessionId: 's1', tabId: 'e1', action: 'ready', revision: 0 }]
    );

    // Buffered reload whose pending frame never fires load still swaps and reports ready on page ready.
    await act(async () => putTab({ id: 'e1', label: 'mjpeg.html', revision: 1, panes: [htmlPane] }));
    assert.equal(frames().length, 2);
    const pending = frames()[1];
    await fromFrame(pending, { type: 'ready' });
    assert.equal(frames().length, 1);
    assert.equal(frames()[0], pending);
    assert.deepEqual(
      sent.filter((c) => c.action === 'ready'),
      [
        { sessionId: 's1', tabId: 'e1', action: 'ready', revision: 0 },
        { sessionId: 's1', tabId: 'e1', action: 'ready', revision: 1 },
      ]
    );
  } finally {
    window.mixdogDesktop.visualizeCommand = prevCommand;
    await act(async () => root.unmount());
  }
});

test('revoking outside network replaces the shown page at once, with no buffered reload', async () => {
  putTab({ id: 'n1', label: 'a.html', revision: 0, networkAllowed: true, panes: [htmlPane] });
  const root = await mount();
  try {
    const [shown] = frames();
    await act(async () => putTab({ id: 'n1', label: 'a.html', revision: 1, panes: [htmlPane] }));
    assert.equal(shown.isConnected, false, 'the permissive page is gone before its replacement loads');
    assert.equal(frames().length, 1);
    assert.equal(frames()[0].classList.contains('visualize-frame-pending'), false);
  } finally {
    await act(async () => root.unmount());
  }
});

test('an agent reopening a kept tab (moved last in the state) leaves every kept page where it is', async () => {
  const pageTab = (id, revision = 0) => ({
    id,
    label: `${id}.html`,
    revision,
    panes: [{ ...htmlPane, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
  });
  const show = (tabs, active) =>
    act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
  await show([pageTab('k1'), pageTab('k2')], 'k1');
  const root = await mount();
  try {
    await show([pageTab('k1'), pageTab('k2')], 'k2');
    const bodies = [...document.querySelectorAll('.visualize-body')];
    assert.equal(bodies.length, 2, 'both tabs stay mounted');
    const moves = [];
    const observer = new window.MutationObserver((records) => moves.push(...records));
    observer.observe(document.querySelector('.visualize-bodies'), { childList: true });
    // The host's reopen of k1 moves it to the end of its tab list.
    await show([pageTab('k2'), pageTab('k1', 1)], 'k1');
    await act(async () => {});
    observer.disconnect();
    assert.deepEqual(moves, [], 'no body left or re-entered the DOM (its frames would reload)');
    assert.deepEqual([...document.querySelectorAll('.visualize-body')], bodies);
    assert.equal(document.querySelector('[data-visualize-body]'), bodies[0], 'k1 is the shown body');
  } finally {
    await act(async () => root.unmount());
  }
});

test('a reload of the same page restores its scroll before the swap; another file just swaps', async (t) => {
  const pass = holdTimers(t);
  putTab({ id: 'b2', label: 'a.html', revision: 0, panes: [htmlPane] });
  const root = await mount();
  try {
    const [shown] = frames();
    await fromFrame(shown, { type: 'scrolled', x: 5, y: 320 });
    await act(async () => putTab({ id: 'b2', label: 'a.html', revision: 1, panes: [htmlPane] }));
    const pending = frames()[1];
    const posted = [];
    pending.contentWindow.postMessage = (message) => posted.push(message);
    await act(async () => pending.dispatchEvent(new window.Event('load')));
    assert.equal(frames().length, 2, 'waits for the new page script before showing');
    await fromFrame(pending, { type: 'ready' });
    assert.deepEqual(
      posted.map((message) => [message.type, message.x, message.y]),
      [['scroll-to', 5, 320]]
    );
    assert.equal(frames().length, 2, 'the restored scroll paints before the page shows');
    await pass(100);
    assert.deepEqual(frames(), [pending]);

    // Another file: nothing to restore, the frame swaps at once.
    const other = { ...htmlPane, target: 'b.html', label: 'b.html', url: 'http://127.0.0.1:1/tok/b.html' };
    await act(async () => putTab({ id: 'b2', label: 'a.html', revision: 2, panes: [other] }));
    const next = frames()[1];
    await act(async () => next.dispatchEvent(new window.Event('load')));
    assert.deepEqual(frames(), [next]);
  } finally {
    await act(async () => root.unmount());
  }
});

test('Elements and Comment bind to the swapped-in frame, even when its ready came before the swap', async (t) => {
  const pass = holdTimers(t);
  putTab({ id: 'b3', label: 'a.html', revision: 0, panes: [htmlPane] });
  const root = await mount();
  try {
    const [shown] = frames();
    const menu = await openMenu();
    await click(menu.find((item) => item.textContent.includes('Elements')));
    await fromFrame(shown, { type: 'scrolled', x: 0, y: 40 });
    await act(async () => putTab({ id: 'b3', label: 'a.html', revision: 1, panes: [htmlPane] }));
    const pending = frames()[1];
    const posted = [];
    pending.contentWindow.postMessage = (message) => posted.push(message.type);
    await act(async () => pending.dispatchEvent(new window.Event('load')));
    // The new page announces itself while it is still hidden (the scroll restore waits for it).
    await fromFrame(pending, { type: 'ready' });
    // The swap, then Elements' own delay.
    await pass(150);
    await pass(500);
    assert.deepEqual(frames(), [pending]);
    assert.ok(posted.includes('scroll-to'));
    assert.ok(posted.includes('state'), `Comment's page state reaches the new page: ${posted}`);
    assert.ok(posted.includes('inspect'), `Elements reads the new page: ${posted}`);
    // A page that is shown first and announces itself afterwards is accepted as before.
    const other = { ...htmlPane, target: 'c.html', label: 'c.html', url: 'http://127.0.0.1:1/tok/c.html' };
    await act(async () => putTab({ id: 'b3', label: 'a.html', revision: 2, panes: [other] }));
    const next = frames()[1];
    const later = [];
    next.contentWindow.postMessage = (message) => later.push(message.type);
    await act(async () => next.dispatchEvent(new window.Event('load')));
    assert.deepEqual(frames(), [next]);
    await fromFrame(next, { type: 'ready' });
    await pass(600);
    assert.ok(later.includes('state') && later.includes('inspect'), `late ready: ${later}`);
  } finally {
    await act(async () => root.unmount());
  }
});

test('the tab strip shares its width like the pane strip and the vertical wheel scrolls it', async () => {
  const tabs = ['커넥터', '대화방 머리 줄 시안', 'Mixy 그림·애니메이션'].map((label, index) => ({
    id: `w${index}`,
    label,
    revision: 0,
    panes: [image(`${index}.png`)],
  }));
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: 'w2' } });
  const root = await mount();
  try {
    const strip = document.querySelector('.visualize-tabs');
    assert.equal(strip.querySelectorAll('.dock-header-chip').length, 3);
    assert.equal(
      strip.querySelector('[data-visualize-tab-id="w1"] .browser-tab-select').title.includes('대화방 머리 줄 시안'),
      true,
      'the full title is the tooltip'
    );
    const scrolled = [];
    strip.scrollBy = (options) => scrolled.push(options.left);
    const wheel = (init) =>
      act(async () => strip.dispatchEvent(new window.WheelEvent('wheel', { bubbles: true, ...init })));
    await wheel({ deltaY: 120 });
    await wheel({ deltaX: 40, deltaY: 5 });
    assert.deepEqual(scrolled, [120], 'only a vertical wheel is mapped; a sideways one scrolls natively');

    // Edge fades follow the scroll position, and drop once the run fits again.
    const fades = () => ['data-fade-start', 'data-fade-end'].filter((name) => strip.hasAttribute(name));
    const geometry = { scrollWidth: 600, clientWidth: 300, scrollLeft: 0 };
    for (const key of Object.keys(geometry)) {
      Object.defineProperty(strip, key, { configurable: true, get: () => geometry[key] });
    }
    const scroll = (left) => {
      geometry.scrollLeft = left;
      return act(async () => strip.dispatchEvent(new window.Event('scroll')));
    };
    await scroll(0);
    assert.deepEqual(fades(), ['data-fade-end']);
    await scroll(150);
    assert.deepEqual(fades(), ['data-fade-start', 'data-fade-end']);
    await scroll(300);
    assert.deepEqual(fades(), ['data-fade-start']);
    geometry.scrollWidth = 300;
    await scroll(0);
    assert.deepEqual(fades(), [], 'a run that fits has no fade');
  } finally {
    await act(async () => root.unmount());
  }
});

test('a two-finger pinch on the panel drives its zoom; one finger is left to scroll', async () => {
  setZoomBarVisible(true);
  putTab({ id: 'z1', label: 'one.png', revision: 0, panes: [image('one.png')] });
  const root = await mount();
  try {
    const panel = document.querySelector('.visualize-pane');
    const touch = (type, points) =>
      act(async () => {
        const event = new window.Event(type, { cancelable: true, bubbles: true });
        Object.defineProperty(event, 'touches', {
          value: points.map(([clientX, clientY]) => ({ clientX, clientY })),
        });
        layer().dispatchEvent(event);
        return event;
      });
    assert.equal(percent(), '100%');
    await touch('touchstart', [[50, 50]]);
    await touch('touchmove', [[50, 120]]);
    assert.equal(percent(), '100%', 'one finger does not zoom');
    await touch('touchstart', [
      [100, 100],
      [200, 100],
    ]);
    await touch('touchmove', [
      [50, 100],
      [250, 100],
    ]);
    assert.equal(percent(), '200%', 'spreading to twice the distance doubles the scale');
    await touch('touchmove', [
      [100, 100],
      [200, 100],
    ]);
    assert.equal(percent(), '100%');
    assert.ok(panel);
  } finally {
    await act(async () => root.unmount());
  }
});

test('switching tabs keeps recent pages mounted (hidden), so switching back does not reload them', async () => {
  const page = (id) => ({
    id,
    label: `${id}.html`,
    revision: 0,
    panes: [{ kind: 'html', label: `${id}.html`, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
  });
  const tabs = ['k1', 'k2', 'k3', 'k4', 'k5', 'k6'].map(page);
  const show = (active) =>
    act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
  applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: 'k1' } });
  const root = await mount();
  try {
    const frameOf = (id) => document.querySelector(`iframe[src$="/${id}.html"]`);
    const first = frameOf('k1');
    assert.ok(first);
    await show('k2');
    assert.equal(frameOf('k1'), first, 'the earlier page stays mounted');
    assert.equal(first.closest('.visualize-body').hasAttribute('data-kept'), true);
    assert.equal(document.querySelectorAll('[data-visualize-body]').length, 1, 'only the shown tab is the panel body');
    assert.equal(document.querySelector('[data-visualize-body]').dataset.visualizeTab, 'k2');
    await show('k1');
    assert.equal(frameOf('k1'), first, 'switching back shows the same frame, not a reload');
    assert.equal(first.closest('.visualize-body').hasAttribute('data-kept'), false);
    for (const id of ['k3', 'k4', 'k5', 'k6']) await show(id);
    assert.equal(frameOf('k1'), null, `at most ${VISUALIZE_KEPT_TABS} pages stay mounted`);
    assert.equal(document.querySelectorAll('.visualize-body').length, VISUALIZE_KEPT_TABS);
  } finally {
    await act(async () => root.unmount());
  }
  assert.deepEqual(visualizeKeptTabs('b', ['a', 'b', 'c', 'd', 'e']), ['b', 'a', 'c', 'd']);
});

/** Two page tabs, `q1` and `q2`, the first shown, on a mocked clock. `kept` and `load` are of the first unless told. */
async function keptPage(t) {
  const page = (id, revision = 0) => ({
    id,
    label: `${id}.html`,
    revision,
    panes: [{ kind: 'html', label: `${id}.html`, target: `${id}.html`, url: `http://127.0.0.1:1/tok/${id}.html` }],
  });
  const publish = (shown, revision) =>
    act(async () =>
      applyVisualizeEvent({
        sessionId: 's1',
        state: { sessionId: 's1', tabs: [page('q1', revision), page('q2')], active: shown },
      })
    );
  await publish('q1');
  let hidden = false;
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  t.after(() => delete document.hidden);
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const render = (shown) =>
    act(async () => root.render(React.createElement(VisualizePane, { sessionId: 's1', active: shown, onClose() {} })));
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(performance, 'now', () => 0);
  const frames = (id) => [...document.querySelectorAll(`iframe[src$="/${id}.html"]`)];
  return {
    publish,
    render,
    tick: (ms = VISUALIZE_REST_MS) => act(async () => t.mock.timers.tick(ms)),
    frames,
    kept: (tab = 0) => document.querySelectorAll('.visualize-body')[tab].getAttribute('data-kept'),
    load: (id = 'q1') => act(async () => frames(id).at(-1).dispatchEvent(new window.Event('load'))),
    hide: (next) =>
      act(async () => {
        hidden = next;
        document.dispatchEvent(new window.Event('visibilitychange'));
      }),
  };
}

test('a kept page rests once it had time to paint, and wakes under the shown one before it is shown', async (t) => {
  const { publish, tick, kept, load } = await keptPage(t);
  const frames = [];
  t.mock.method(globalThis, 'requestAnimationFrame', (callback) => frames.push(callback));
  const frame = () =>
    act(async () => {
      for (const callback of frames.splice(0)) callback();
    });
  await publish('q2');
  await load('q2');
  assert.equal(kept(1), null, 'a page opened for the first time shows at once');
  await tick();
  assert.equal(kept(), '', 'a page that has not loaded goes on');
  await load();
  await tick(VISUALIZE_REST_MS - 1);
  assert.equal(kept(), '', 'it has time to paint');
  await tick(1);
  assert.equal(kept(), 'resting');

  await publish('q1');
  assert.deepEqual([kept(), kept(1)], ['', null], 'it wakes under the shown page');
  await frame();
  assert.deepEqual([kept(), kept(1)], ['', null], 'its first frame comes one after the wake');
  await frame();
  assert.deepEqual([kept(), kept(1)], [null, ''], 'then it is shown');

  await publish('q2');
  assert.deepEqual([kept(), kept(1)], ['', null], 'a page not yet at rest shows at once');
});

test('a page mounted again after its source was shown does not rest before it has loaded again', async (t) => {
  const pane = await keptPage(t);
  await pane.load();
  await openMenu();
  await click(
    [...document.querySelectorAll('.dock-header-menu button')].find((item) => /Source/.test(item.textContent))
  );
  assert.equal(document.querySelector('iframe[src$="/q1.html"]'), null, 'the source stands in for the page');
  await pane.publish('q2');
  assert.ok(document.querySelector('iframe[src$="/q1.html"]'), 'kept, the page is mounted again');
  await pane.tick();
  assert.equal(pane.kept(), '', 'still loading');
  await pane.load();
  await pane.tick();
  assert.equal(pane.kept(), 'resting');
});

test('a page that only announced itself does not rest: it has not painted', async (t) => {
  const pane = await keptPage(t);
  await pane.publish('q2');
  await act(async () =>
    window.dispatchEvent(
      new window.MessageEvent('message', {
        data: { __mixdogVisualize: 1, type: 'ready' },
        source: document.querySelector('iframe[src$="/q1.html"]').contentWindow,
      })
    )
  );
  await pane.tick();
  assert.equal(pane.kept(), '');
});

test("a paired device's page does not rest: nothing here tells when it has painted", async (t) => {
  window.mixdogDesktop.visualizePaneSource = () => new Promise(() => {});
  t.after(() => delete window.mixdogDesktop.visualizePaneSource);
  const pane = await keptPage(t);
  await pane.publish('q2');
  await pane.tick();
  assert.equal(pane.kept(), '');
});

test('a page rests only after its time to paint passed on screen', async (t) => {
  const pane = await keptPage(t);
  await pane.load();
  await pane.publish('q2');
  await pane.render(false);
  await pane.tick();
  assert.equal(pane.kept(), '', 'the panel was closed');
  await pane.render(true);
  await pane.hide(true);
  await pane.tick();
  assert.equal(pane.kept(), '', 'the window was hidden');
  await pane.hide(false);
  await pane.tick(VISUALIZE_REST_MS - 1);
  assert.equal(pane.kept(), '');
  await pane.tick(1);
  assert.equal(pane.kept(), 'resting');
});

test('a kept page whose file changes goes instead of loading it, and loads it when it is shown', async (t) => {
  const pane = await keptPage(t);
  await pane.load();
  const [before] = pane.frames('q1');
  await pane.publish('q2');
  await pane.tick();
  assert.equal(pane.kept(), 'resting');
  const added = [];
  const observer = new window.MutationObserver((records) => added.push(...records.flatMap((r) => [...r.addedNodes])));
  observer.observe(document.querySelector('.visualize-bodies'), { childList: true, subtree: true });
  await pane.publish('q2', 1);
  assert.deepEqual(pane.frames('q1'), [], 'its page went');
  await pane.publish('q2', 2);
  observer.disconnect();
  assert.deepEqual(added, [], 'neither revision was loaded unseen');

  const ready = [];
  t.mock.method(window.mixdogDesktop, 'visualizeCommand', async (command) => void ready.push(command));
  await pane.publish('q1', 2);
  const [after] = pane.frames('q1');
  assert.ok(after && after !== before);
  assert.equal(document.querySelector('[data-visualize-body]').dataset.visualizeTab, 'q1', 'it shows at once');
  await pane.load();
  assert.deepEqual(
    ready.filter(({ action }) => action === 'ready').map(({ tabId, revision }) => [tabId, revision]),
    [['q1', 2]],
    'the host hears that the current revision is in'
  );
});

test('a kept page goes after a short while unseen; a return before that keeps it and starts it over', async (t) => {
  const pane = await keptPage(t);
  const [page] = pane.frames('q1');
  await pane.publish('q2');
  await pane.tick(VISUALIZE_UNSEEN_MS - 1);
  assert.deepEqual(pane.frames('q1'), [page]);
  await pane.publish('q1');
  assert.deepEqual(pane.frames('q1'), [page], 'the same page, not a reload');
  await pane.publish('q2');
  await pane.tick(VISUALIZE_UNSEEN_MS - 1);
  assert.deepEqual(pane.frames('q1'), [page]);
  await pane.tick(1);
  assert.deepEqual(pane.frames('q1'), []);
  assert.equal(pane.frames('q2').length, 1, 'the shown page stays');
  await pane.publish('q1');
  assert.equal(pane.frames('q1').length, 1);
});

test('the shown page goes once the pane was off screen for a short while, and loads again with it', async (t) => {
  const pane = await keptPage(t);
  const [page] = pane.frames('q1');
  await pane.render(false);
  await pane.tick(VISUALIZE_UNSEEN_MS - 1);
  await pane.render(true);
  await pane.tick(VISUALIZE_UNSEEN_MS);
  assert.deepEqual(pane.frames('q1'), [page], 'back in time: the same page');
  await pane.render(false);
  await pane.tick(VISUALIZE_UNSEEN_MS);
  assert.deepEqual(pane.frames('q1'), []);
  await pane.render(true);
  assert.equal(pane.frames('q1').length, 1);
  assert.ok(document.querySelector('[data-visualize-body] iframe'));
});

test('a minimized window keeps the shown page, not the kept ones', async (t) => {
  const pane = await keptPage(t);
  await pane.publish('q2');
  const [page] = pane.frames('q2');
  await pane.hide(true);
  await pane.tick(IDLE_RELEASE_MS * 2);
  assert.deepEqual(pane.frames('q2'), [page]);
  assert.deepEqual(pane.frames('q1'), []);
});

const regionPin = (pane, note) =>
  addVisualizePin('s1', {
    tabId: 'q1',
    tabLabel: 'q1.html',
    pane,
    paneKind: 'html',
    file: 'q1.html',
    note,
    label: 'Region',
    target: { type: 'region', view: { x: 0.1, y: 0.1, width: 0.2, height: 0.2 } },
  });
const openNotes = () => [...document.querySelectorAll('.visualize-region-note textarea')].map(({ value }) => value);

test('a page with a comment being written on it stays while the pane is off screen', async (t) => {
  const pane = await keptPage(t);
  t.after(resetVisualizeFeedback);
  const pin = regionPin(0, 'wider');
  await act(async () => requestVisualizePinOpen('s1', pin.id));
  assert.deepEqual(openNotes(), ['wider']);
  const [page] = pane.frames('q1');
  await pane.render(false);
  await pane.publish('q1', 1);
  await pane.tick(IDLE_RELEASE_MS);
  assert.equal(pane.frames('q1')[0], page);
  assert.deepEqual(openNotes(), ['wider']);
});

test('a comment being written on the second pane keeps the tab, with an empty card open on the first', async (t) => {
  const pane = await keptPage(t);
  t.after(resetVisualizeFeedback);
  const html = (name) => ({ kind: 'html', label: name, target: name, url: `http://127.0.0.1:1/tok/${name}` });
  const tabs = [{ id: 'q1', label: 'q1.html', revision: 0, panes: [html('q1.html'), html('q2.html')] }];
  await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active: 'q1' } }));
  for (const pin of [regionPin(0, ''), regionPin(1, 'wider')]) {
    await act(async () => requestVisualizePinOpen('s1', pin.id));
  }
  assert.deepEqual(openNotes(), ['', 'wider']);
  await pane.render(false);
  await pane.tick(IDLE_RELEASE_MS);
  assert.deepEqual(openNotes(), ['', 'wider']);
});

test('a static pane draws a new revision unseen, also once it went: the host waits for its report', async (t) => {
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  t.after(() => delete globalThis.getComputedStyle);
  const pane = await keptPage(t);
  const reports = [];
  t.mock.method(window.mixdogDesktop, 'visualizeCommand', async (command) => {
    if (command.action === 'render') reports.push(command.renderId);
  });
  const show = (active, revision) => {
    const inline = { kind: 'svg', source: `<svg><text>${revision}</text></svg>` };
    const flow = { kind: 'inline', label: 'flow', target: 'flow', url: '', renderId: `r${revision}`, inline };
    const tabs = [
      { id: 'n1', label: 'flow', revision, panes: [flow] },
      { id: 'n2', label: 'two.png', revision: 0, panes: [image('two.png')] },
    ];
    return act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
  };
  const drawn = async (count) => {
    while (reports.length < count) await act(() => new Promise((resolve) => setImmediate(resolve)));
    return reports;
  };
  await show('n1', 0);
  assert.deepEqual(await drawn(1), ['r0']);
  await show('n2', 0);
  await show('n2', 1);
  assert.deepEqual(await drawn(2), ['r0', 'r1']);
  await pane.tick(IDLE_RELEASE_MS);
  assert.equal(document.querySelectorAll('.visualize-body').length, 1);
  await show('n2', 2);
  assert.deepEqual(await drawn(3), ['r0', 'r1', 'r2']);
});

test('a picture that moves is drawn in a frame without the app’s origin, a still one and Markdown in the window', async (t) => {
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  t.after(() => delete globalThis.getComputedStyle);
  const reports = [];
  t.mock.method(window.mixdogDesktop, 'visualizeCommand', async (command) => {
    if (command.action === 'render') reports.push(command.renderId);
  });
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const show = async (renderId, kind, source) => {
    const pane = { kind: 'inline', label: renderId, target: renderId, url: '', renderId, inline: { kind, source } };
    await act(async () => putTab({ id: renderId, label: renderId, revision: 0, panes: [pane] }));
    const frame = () => document.querySelector(`iframe[title="${renderId}"]`);
    while (!frame()) await act(() => new Promise((resolve) => setImmediate(resolve)));
    return frame();
  };
  const motion = '<style>@keyframes a{to{opacity:0}}*{animation:a 1s infinite}</style>';

  const still = await show('still', 'svg', '<svg><path d="M0 0H9"/></svg>');
  assert.equal(still.getAttribute('sandbox'), 'allow-same-origin');
  assert.ok(still.hasAttribute('data-visualize-inline'));
  assert.deepEqual(reports, ['still']);

  const moving = await show('moving', 'svg', `<svg>${motion}<path d="M0 0H9"/></svg>`);
  assert.equal(moving.getAttribute('sandbox'), 'allow-scripts');
  // Its rest is the pages' one: hidden like a frame of this window, it would come back blank.
  assert.equal(moving.hasAttribute('data-visualize-inline'), false);
  assert.match(moving.getAttribute('srcdoc'), /default-src 'none'/);
  await act(async () => moving.dispatchEvent(new window.Event('load')));
  await act(async () => moving.dispatchEvent(new window.Event('load')));
  assert.deepEqual(reports, ['still', 'moving'], 'one report, however often the frame loads');

  const prose = await show('prose', 'markdown', `${motion}\n\n# Title`);
  assert.equal(prose.getAttribute('sandbox'), 'allow-same-origin', 'Markdown stays where it is');
});

test('pictures drawn after their tab came up count toward the frames kept alive', async (t) => {
  globalThis.getComputedStyle = window.getComputedStyle.bind(window);
  t.after(() => delete globalThis.getComputedStyle);
  t.mock.method(window.mixdogDesktop, 'visualizeCommand', async () => {});
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const motion = '<style>@keyframes a{to{opacity:0}}*{animation:a 1s infinite}</style>';
  for (const [kind, style] of [
    ['moving', motion],
    ['still', ''],
  ]) {
    const tabs = [1, 2, 3].map((n) => ({
      id: `${kind}${n}`,
      label: `${kind}${n}`,
      revision: 0,
      panes: ['a', 'b'].map((side) => {
        const label = `${kind}${n}${side}`;
        const inline = { kind: 'svg', source: `<svg>${style}<text>${label}</text></svg>` };
        return { kind: 'inline', label, target: label, url: '', renderId: label, inline };
      }),
    }));
    const frames = () => [...document.querySelectorAll('.visualize-body iframe')].map(({ title }) => title);
    for (const { id: active } of tabs) {
      await act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
      while (!frames().includes(`${active}a`) || !frames().includes(`${active}b`))
        await act(() => new Promise((resolve) => setImmediate(resolve)));
      assert.ok(frames().length <= 4, `${active}: ${frames()}`);
    }
    const latest = ['2a', '2b', '3a', '3b'].map((name) => kind + name);
    assert.deepEqual(frames(), latest, 'the longest unseen went');
  }
});

test('a file-change update marks a background tab with a dot and does not switch to it', async () => {
  const two = (n) => ({
    sessionId: 's1',
    active: 'd1',
    tabs: [
      { id: 'd1', label: 'one.png', revision: 0, panes: [image('one.png')] },
      { id: 'd2', label: 'two.png', revision: n, panes: [image('two.png')] },
    ],
  });
  applyVisualizeEvent({ sessionId: 's1', state: two(0) });
  const root = await mount();
  try {
    const dot = (id) => document.querySelector(`[data-visualize-tab-id="${id}"] .visualize-tab-updated`);
    await act(async () => applyVisualizeEvent({ sessionId: 's1', state: two(1), updated: 'd2' }));
    assert.ok(dot('d2'), 'the updated background tab wears the dot');
    assert.equal(dot('d1'), null);
    assert.ok(document.querySelector('[data-visualize-tab-id="d1"].is-active'), 'the active tab did not change');
    await click(document.querySelector('[data-visualize-tab-id="d2"] .browser-tab-select'));
    assert.equal(dot('d2'), null, 'viewing the tab clears the dot');
  } finally {
    await act(async () => root.unmount());
  }
});

test('the tab menu closes tabs in one go, on the right-clicked tab before the selected one goes', async (t) => {
  let tabs = ['m1', 'm2', 'm3', 'm4'].map((id) => ({
    id,
    label: `${id}.png`,
    revision: 0,
    panes: [image(`${id}.png`)],
  }));
  let active = 'm4';
  const publish = () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } });
  const sent = [];
  // As the host answers: closing the selected tab selects the last one left.
  t.mock.method(window.mixdogDesktop, 'visualizeCommand', async ({ action, tabId }) => {
    if (action !== 'activate' && action !== 'close') return;
    sent.push([action, tabId]);
    if (action === 'activate') active = tabId;
    else {
      tabs = tabs.filter(({ id }) => id !== tabId);
      if (active === tabId) active = tabs.at(-1)?.id ?? null;
    }
    publish();
  });
  publish();
  const root = await mount();
  t.after(() => act(async () => root.unmount()));
  const tab = (id) => document.querySelector(`[data-visualize-tab-id="${id}"]`);
  const selected = () => document.querySelector('.visualize-tabs .is-active').dataset.visualizeTabId;

  await openTabMenu(tab('m2'));
  assert.deepEqual(tabMenuItems(), [
    ['Close tab', true],
    ['Close Others', true],
    ['Close to the Right', true],
  ]);
  assert.deepEqual([selected(), sent], ['m4', []], 'opening the menu selects nothing');
  await pickTabMenu('Close to the Right');
  assert.deepEqual(sent.splice(0), [
    ['activate', 'm2'],
    ['close', 'm3'],
    ['close', 'm4'],
  ]);
  assert.equal(selected(), 'm2');

  await pressTabMenuKey(tab('m2').querySelector('[role="tab"]'));
  assert.deepEqual(tabMenuItems().at(-1), ['Close to the Right', false]);
  await pickTabMenu('Close Others');
  assert.deepEqual(sent.splice(0), [['close', 'm1']], 'the selected tab stays selected');
  await click(tab('m2').querySelector('[role="tab"]'));
  assert.deepEqual(tabMenuItems(), [], 'a plain press opens no menu');
  await openTabMenu(tab('m2'));
  assert.deepEqual(tabMenuItems(), [
    ['Close tab', true],
    ['Close Others', false],
    ['Close to the Right', false],
  ]);
  // The agent closes the tab under the open menu, which goes with it.
  tabs = [{ id: 'm5', label: 'm5.png', revision: 0, panes: [image('m5.png')] }];
  active = 'm5';
  await act(async () => publish());
  assert.deepEqual(tabMenuItems(), []);
});

test('the shared toggle reaches the browser pill and every panel at once', async () => {
  setZoomBarVisible(true);
  const { browserHeaderActions } = await import('./BrowserPane.lazy.tsx');
  const actions = browserHeaderActions({
    currentUrl: 'https://a.test/',
    viewportPresetId: 'responsive',
    selectViewportPreset() {},
    credentialSuggestions: [],
    credentialBusy: false,
    credentialStatus: 'idle',
    fillStoredCredential() {},
  });
  const item = actions.find((action) => action.id === 'zoom-bar');
  assert.equal(item.label, 'Zoom bar');
  assert.equal(item.checked, true);
  item.onSelect();
  assert.equal(readZoomBarVisible(), false);
  assert.equal(
    browserHeaderActions({
      currentUrl: '',
      viewportPresetId: 'responsive',
      selectViewportPreset() {},
      credentialSuggestions: [],
      credentialBusy: false,
      credentialStatus: 'idle',
      fillStoredCredential() {},
    }).find((action) => action.id === 'zoom-bar').checked,
    false
  );
  setZoomBarVisible(true);
  assert.equal(typeof BrowserZoomPill, 'function');
});

test('split panes stay stacked at fractional width 719.5px and only switch side-by-side at 720px', async () => {
  const observers = [];
  const OriginalResizeObserver = globalThis.ResizeObserver;
  globalThis.ResizeObserver = class {
    constructor(callback) {
      this.callback = callback;
      observers.push(this);
    }
    observe(target) {
      this.target = target;
    }
    unobserve() {}
    disconnect() {}
  };
  putTab({
    id: 'w-frac',
    label: 'split',
    revision: 0,
    panes: [image('a.png'), image('b.png')],
  });
  const root = await mount();
  try {
    const body = document.querySelector('.visualize-body');
    const bodyObserver = observers.find((observer) => observer.target === body);
    assert.ok(bodyObserver, 'ResizeObserver watches the visualize body');
    await act(async () => {
      bodyObserver.callback([{ contentRect: { width: 719.5 } }]);
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(body.classList.contains('is-stacked'), true, '719.5px stays stacked instead of rounding up to 720px');
    await act(async () => {
      bodyObserver.callback([{ contentRect: { width: 720 } }]);
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
    assert.equal(body.classList.contains('is-stacked'), false, '720px switches side-by-side');
  } finally {
    globalThis.ResizeObserver = OriginalResizeObserver;
    await act(async () => root.unmount());
  }
});

test('a hidden kept live image unmounts when missing, stays unmounted across return and switch-away, and shows its new revision once recovered', async () => {
  const show = (tabs, active) =>
    act(async () => applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs, active } }));
  const tabA = (extra = {}) => ({ id: 'img-a', label: 'a.png', revision: 0, panes: [image('a.png')], ...extra });
  const tabB = { id: 'img-b', label: 'b.png', revision: 0, panes: [image('b.png')] };
  const tabC = { id: 'img-c', label: 'c.png', revision: 0, panes: [image('c.png')] };

  await show([tabA(), tabB, tabC], 'img-a');
  const root = await mount();
  try {
    await show([tabA(), tabB, tabC], 'img-c');
    await show([tabA(), tabB, tabC], 'img-b');
    const keptSiblingImg = document.querySelector('img[src="x://c.png"]');
    const activeImg = document.querySelector('img[src="x://b.png"]');
    assert.ok(document.querySelector('img[src="x://a.png"]'), 'non-missing kept image stays mounted');
    assert.ok(keptSiblingImg);
    assert.ok(activeImg);

    await show([tabA({ missing: true }), tabB, tabC], 'img-b');
    assert.equal(document.querySelector('img[src="x://a.png"]'), null, 'hidden missing live image unmounts');
    assert.equal(document.querySelector('.visualize-body[data-kept] [role="status"]'), null, 'no hidden status notice');
    assert.equal(
      document.querySelector('img[src="x://c.png"]'),
      keptSiblingImg,
      'non-missing kept sibling stays mounted'
    );
    assert.equal(document.querySelector('img[src="x://b.png"]'), activeImg, 'active sibling stays mounted');

    await show([tabA({ missing: true }), tabB, tabC], 'img-a');
    const notice = document.querySelector('[data-visualize-body][data-visualize-tab="img-a"] [role="status"]');
    assert.ok(notice, 'returning to the missing tab shows the removed-file placeholder');
    assert.match(notice.textContent, /This file was removed/);
    assert.equal(document.querySelector('img[src="x://a.png"]'), null);

    await show([tabA({ missing: true }), tabB, tabC], 'img-b');
    assert.equal(
      document.querySelector('img[src="x://a.png"]'),
      null,
      'switching away does not remount the missing image'
    );
    assert.equal(document.querySelector('.visualize-body[data-kept] [role="status"]'), null);
    assert.equal(document.querySelector('img[src="x://b.png"]'), activeImg);
    assert.equal(document.querySelector('img[src="x://c.png"]'), keptSiblingImg);

    const recoveredA = tabA({ revision: 1, panes: [image('a.png', { url: 'x://a-recovered.png' })] });
    await show([recoveredA, tabB, tabC], 'img-b');
    assert.equal(document.querySelector('img[src="x://a-recovered.png"]'), null, 'the new revision waits to be shown');
    await show([recoveredA, tabB, tabC], 'img-a');
    assert.ok(
      document.querySelector('[data-visualize-body][data-visualize-tab="img-a"] img[src="x://a-recovered.png"]'),
      'returning after recovery shows the recovered image'
    );
    assert.equal(document.querySelector('[data-visualize-body] [role="status"]'), null);
  } finally {
    await act(async () => root.unmount());
  }
});

test('a missing hidden image releases neither its media siblings nor a separate comparison', async () => {
  const compareTab = {
    id: 'keep-cmp',
    label: 'compare',
    revision: 0,
    compare: true,
    version: 1,
    versions: [{ n: 1, at: 1 }],
    panes: [image('v1.png', { version: 1 }), image('live.png')],
  };
  const mediaTab = {
    id: 'keep-media',
    label: 'mixed',
    revision: 0,
    panes: [
      image('gone.png'),
      { kind: 'video', label: 'clip.mp4', target: 'clip.mp4', url: 'x://clip.mp4' },
      { kind: 'audio', label: 'note.mp3', target: 'note.mp3', url: 'x://note.mp3' },
    ],
  };
  const show = (active, missing) =>
    act(async () =>
      applyVisualizeEvent({
        sessionId: 's1',
        state: { sessionId: 's1', tabs: [compareTab, { ...mediaTab, missing }], active },
      })
    );
  await show('keep-media', false);
  const root = await mount();
  try {
    await show('keep-cmp', false);
    const cmpV1 = document.querySelector('img[src="x://v1.png"]');
    const cmpLive = document.querySelector('img[src="x://live.png"]');
    const video = document.querySelector('video[src="x://clip.mp4"]');
    const audio = document.querySelector('audio[src="x://note.mp3"]');
    assert.ok(cmpV1 && cmpLive && video && audio);
    assert.ok(document.querySelector('img[src="x://gone.png"]'));

    await show('keep-cmp', true);
    assert.equal(document.querySelector('img[src="x://gone.png"]'), null, 'missing live image pane unmounts');
    assert.equal(document.querySelector('video[src="x://clip.mp4"]'), video, 'hidden video pane stays mounted');
    assert.equal(document.querySelector('audio[src="x://note.mp3"]'), audio, 'hidden audio pane stays mounted');
    assert.equal(document.querySelector('img[src="x://v1.png"]'), cmpV1, 'compare kept-version pane stays mounted');
    assert.equal(document.querySelector('img[src="x://live.png"]'), cmpLive, 'compare live pane stays mounted');
  } finally {
    await act(async () => root.unmount());
  }
});

test('a network-off page frame carries a policy that allows no worker; an allowed one carries none', async () => {
  const frameWith = async (networkAllowed) => {
    putTab({
      id: 'w1',
      label: 'page.html',
      revision: 0,
      networkAllowed,
      panes: [{ kind: 'html', label: 'page.html', target: 'page.html', url: 'http://127.0.0.1:1/tok/page.html' }],
    });
    const root = await mount();
    const frame = document.querySelector('.visualize-pane-content iframe');
    const policy = frame.getAttribute('csp');
    await act(async () => root.unmount());
    return policy;
  };
  assert.equal(await frameWith(false), "worker-src 'none'");
  assert.equal(await frameWith(true), null);
  restore();
});
