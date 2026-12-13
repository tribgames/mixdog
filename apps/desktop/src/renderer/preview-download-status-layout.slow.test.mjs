// A preview a paired device downloads before it shows, in real Chrome on the app's stylesheets: in the file preview's
// loading notice and in Visualize, its line, bar and Cancel stack inside the pane on every phone width at default and
// large text, Cancel on one line and a 36px target; Visualize's Retry / Cancel and the Session unavailable Retry are
// the app's button, readable in dark and light.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { appStyles, measureIds, paintState } from './test-support/app-styles.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  jsdom: { url: 'https://relay.test/' },
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'window', 'KeyboardEvent', 'WheelEvent', 'MouseEvent'],
  actEnvironment: false,
});
test.after(() => restore());
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
window.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = (handle) => clearTimeout(handle);
globalThis.getComputedStyle = window.getComputedStyle.bind(window);

let download;
// A paired device without the media lane: the pane's file is read whole, its bytes reported as they come.
const readWhole = (_session, _tab, _index, options) => {
  download = options;
  return new Promise((_resolve, reject) =>
    options.signal.addEventListener('abort', () => reject(new DOMException('Cancelled', 'AbortError')))
  );
};
let source = readWhole;
window.mixdogDesktop = {
  visualizeCommand: async () => ({}),
  visualizePaneSource: (...args) => source(...args),
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { EditorPaneLoadingSurface } = await import('./editor-pane-surfaces.tsx');
const { VisualizePane } = await import('./VisualizePane.tsx');
const { applyVisualizeEvent } = await import('./visualize-store.ts');
const { notifyMediaSessionChanged } = await import('./remote-file-preview.ts');
const { SessionUnavailableCover } = await import('./session-unavailable-cover.tsx');

const MB = 1024 * 1024;
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

/** The editor's loading notice and the Visualize pane mid-download, then Visualize after Cancel (its Retry). */
async function surfaces() {
  const host = document.getElementById('root');
  const editorRoot = createRoot(host);
  await act(async () =>
    editorRoot.render(
      React.createElement(EditorPaneLoadingSurface, {
        breadcrumbs: null,
        download: { received: 3.2 * MB, total: 128 * MB },
        onCancel() {},
      })
    )
  );
  const editor = host.innerHTML;
  await act(async () => editorRoot.unmount());

  applyVisualizeEvent({
    sessionId: 's1',
    state: {
      sessionId: 's1',
      tabs: [
        { id: 'v', label: 'v.mp4', revision: 0, panes: [{ kind: 'video', label: 'v.mp4', target: 'v.mp4', url: '' }] },
      ],
      active: 'v',
    },
  });
  const root = createRoot(host);
  await act(async () =>
    root.render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }))
  );
  await settle();
  await act(async () => download.onProgress(3.2 * MB, 128 * MB));
  const downloading = host.innerHTML;
  const cancel = [...host.querySelectorAll('.visualize-pane-content button')].find((b) => b.textContent === 'Cancel');
  await act(async () => cancel.dispatchEvent(new window.MouseEvent('click', { bubbles: true })));
  await settle();
  const cancelled = host.innerHTML;
  await act(async () => root.unmount());

  const cardRoot = createRoot(host);
  await act(async () => cardRoot.render(React.createElement(SessionUnavailableCover, { onRetry() {} })));
  const unavailable = host.innerHTML;
  await act(async () => cardRoot.unmount());
  return { editor, downloading, cancelled, unavailable };
}

/** Three streamed videos stacked in one tab, the first one's reload failed: its banner offers Retry. */
async function stackedFailure() {
  const loads = new Map();
  source = (_session, _tab, index) => {
    const n = (loads.get(index) ?? 0) + 1;
    loads.set(index, n);
    return index === 0 && n > 1
      ? Promise.reject(new Error('The connection to the PC was lost.'))
      : Promise.resolve({ kind: 'video', url: `https://relay.test/media/${index}?sid=${n}` });
  };
  applyVisualizeEvent({
    sessionId: 's1',
    state: {
      sessionId: 's1',
      tabs: [
        {
          id: 'stack',
          label: 'clips',
          revision: 0,
          panes: [0, 1, 2].map((i) => ({ kind: 'video', label: `clip-${i}.mp4`, target: `clip-${i}.mp4`, url: '' })),
        },
      ],
      active: 'stack',
    },
  });
  // jsdom lays nothing out: the body measures a phone's width, so the pane stacks its three as it does there.
  const measure = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    return this.classList.contains('visualize-body') ? { ...measure.call(this), width: 375 } : measure.call(this);
  };
  const host = document.getElementById('root');
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(React.createElement(VisualizePane, { sessionId: 's1', active: true, onClose() {} }))
    );
    await settle();
    await act(async () => notifyMediaSessionChanged());
    await settle();
    assert.ok(host.querySelector('.visualize-body.is-stacked'), 'the panes stack');
    assert.ok(host.querySelector('.visualize-resource-failures > button'), 'the failed reload offers Retry');
    return host.innerHTML;
  } finally {
    await act(async () => root.unmount());
    window.HTMLElement.prototype.getBoundingClientRect = measure;
    source = readWhole;
  }
}

// The entry's sheets (bootstrap-styles.ts opens with ui/tokens.css, the .mx-button rules) and the pane's own.
const styles = async () =>
  [
    await readFile(new URL('./ui/tokens.css', import.meta.url), 'utf8'),
    await appStyles(),
    await readFile(new URL('./visualize.css', import.meta.url), 'utf8'),
  ].join('\n');

const frame = (id, width, html, height = 640) =>
  `<div id="${id}" style="display:flex;flex-direction:column;width:${width}px;height:${height}px">${html}</div>`;

const layout = (page) =>
  page.evaluate(async () => {
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const out = {};
    for (const id of ['editor', 'visualize']) {
      const area = document.getElementById(id).getBoundingClientRect();
      const status = document.querySelector(`#${id} .preview-download-status`);
      const [label, bar, cancel] = ['p', '[role="progressbar"]', 'button'].map((s) => status.querySelector(s));
      const box = (node) => node.getBoundingClientRect();
      const words = document.createRange();
      words.selectNodeContents(cancel);
      // One line box per line of the button's text.
      const lines = new Set([...words.getClientRects()].map((rect) => Math.round(rect.top))).size;
      const inside = [label, bar, cancel].every(
        (node) => box(node).left >= area.left - 0.5 && box(node).right <= area.right + 0.5
      );
      out[id] = {
        cancelLines: lines,
        cancelSize: [Math.round(box(cancel).width), Math.round(box(cancel).height)],
        stacked: box(label).bottom <= box(bar).top + 0.5 && box(bar).bottom <= box(cancel).top + 0.5,
        inside,
        barWidth: Math.round(box(bar).width),
        fill: Math.round((box(bar.firstElementChild).width / box(bar).width) * 1000) / 10,
      };
    }
    return out;
  });

test('a preview downloading before it shows stacks its line, bar and one-line Cancel on every phone width and text size', async (t) => {
  const { editor, downloading } = await surfaces();
  const css = await styles();
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  for (const [width, phone] of [
    [280, true],
    [320, true],
    [375, true],
    [412, true],
    [900, false],
  ]) {
    await page.setViewport({ width, height: 1400, hasTouch: phone });
    for (const scale of ['', '--mx-ui-scale:1.5']) {
      await page.setContent(
        `<!doctype html><html data-mixdog-theme="dark"${phone ? ' data-mixdog-mobile-tabs="true"' : ''} style="${scale}">
          <body>${frame('editor', width, editor)}${frame('visualize', width, downloading)}</body></html>`
      );
      await page.addStyleTag({ content: css });
      const where = `${width}px ${scale ? 'large' : 'default'} text`;
      const measured = await layout(page);
      for (const [surface, m] of Object.entries(measured)) {
        assert.equal(m.cancelLines, 1, `${where} ${surface}: Cancel on one line`);
        assert.ok(m.stacked, `${where} ${surface}: line, bar and Cancel stack`);
        assert.ok(m.inside, `${where} ${surface}: all inside the pane`);
        assert.ok(m.barWidth >= 120, `${where} ${surface}: the bar has room (${m.barWidth}px)`);
        assert.ok(Math.abs(m.fill - 2.5) < 0.2, `${where} ${surface}: the bar fills to the bytes read (${m.fill}%)`);
        if (phone) {
          const [w, h] = m.cancelSize;
          assert.ok(w >= 36 && h >= 36, `${where} ${surface}: Cancel is a 36px touch target (${w}x${h})`);
        }
      }
    }
  }
});

test('a failed reload in a stack of three video panes shows its whole Retry, a 36px target, on every phone width and text size', async (t) => {
  const stacked = await stackedFailure();
  const css = await styles();
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  for (const width of [280, 320, 375, 412]) {
    await page.setViewport({ width, height: 568, hasTouch: true });
    for (const scale of ['', '--mx-ui-scale:1.5']) {
      await page.setContent(
        `<!doctype html><html data-mixdog-theme="dark" data-mixdog-mobile-tabs="true" style="${scale}">
          <body>${frame('stack', width, stacked, 568)}</body></html>`
      );
      await page.addStyleTag({ content: css });
      const where = `${width}px ${scale ? 'large' : 'default'} text`;
      const m = await page.evaluate(async () => {
        await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
        const retry = document.querySelector('#stack .visualize-resource-failures > button');
        const banner = retry.parentElement;
        const cells = [...document.querySelectorAll('#stack .visualize-pane-cell')].map((cell) =>
          cell.getBoundingClientRect()
        );
        const r = retry.getBoundingClientRect();
        const c = retry.closest('.visualize-pane-cell').getBoundingClientRect();
        // The middle of each edge, two pixels in (its rounded corners take no taps), and its centre are the
        // button's own to tap.
        const midX = (r.left + r.right) / 2;
        const midY = (r.top + r.bottom) / 2;
        const missed = [
          [midX, r.top + 2],
          [midX, r.bottom - 2],
          [r.left + 2, midY],
          [r.right - 2, midY],
          [midX, midY],
        ]
          .map(([x, y]) => document.elementFromPoint(x, y))
          .filter((hit) => !retry.contains(hit))
          .map((hit) => (hit ? `${hit.tagName.toLowerCase()}.${[...hit.classList].join('.')}` : 'nothing'));
        return {
          stacked: cells.length === 3 && cells[0].bottom <= cells[1].top + 0.5 && cells[1].bottom <= cells[2].top + 0.5,
          size: [Math.round(r.width), Math.round(r.height)],
          unclipped: banner.scrollHeight <= banner.clientHeight + 0.5,
          inCell:
            r.top >= c.top - 0.5 && r.bottom <= c.bottom + 0.5 && r.left >= c.left - 0.5 && r.right <= c.right + 0.5,
          missed,
        };
      });
      assert.ok(m.stacked, `${where}: the three panes stack`);
      assert.ok(m.unclipped, `${where}: the banner shows all it holds`);
      assert.ok(m.inCell, `${where}: Retry inside its pane`);
      assert.deepEqual(m.missed, [], `${where}: all of Retry takes taps`);
      const [w, h] = m.size;
      assert.ok(w >= 36 && h >= 36, `${where}: Retry is a 36px touch target (${w}x${h})`);
    }
  }
});

test('Visualize Retry / Cancel and the Session unavailable Retry read at 4.5:1 or more, the bar 3:1, dark and light', async (t) => {
  const { downloading, cancelled, unavailable } = await surfaces();
  const css = await styles();
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 375, height: 1800, hasTouch: true });
  // The Session unavailable card lies over the conversation it stands in for.
  await page.setContent(
    `<!doctype html><html><body>${frame('visualize', 375, downloading)}${frame('retry', 375, cancelled)}
      <div style="position:relative;height:320px">${unavailable}</div></body></html>`
  );
  await page.addStyleTag({ content: css });
  await page.evaluate(() => {
    document.querySelector('#visualize .preview-download-status button').id = 'cancel';
    document.querySelector('#retry .visualize-empty button').id = 'retry-button';
    document.querySelector('.session-unavailable-card button').id = 'session-retry';
    document.querySelector('#visualize [role="progressbar"] > i').id = 'fill';
  });
  for (const theme of ['dark', 'light']) {
    await paintState(page, { theme, phone: true });
    // The bar's fill as ink, so the probe measures it against the track and pane it sits on.
    await page.evaluate(() => {
      const fill = document.getElementById('fill');
      fill.style.color = '';
      fill.style.background = '';
      fill.style.color = getComputedStyle(fill).backgroundColor;
      fill.style.background = 'transparent';
    });
    const measured = await measureIds(page, ['cancel', 'retry-button', 'session-retry', 'fill']);
    t.diagnostic(
      `${theme}: ${Object.entries(measured)
        .map(([id, m]) => `${id} ${m.ratio}:1`)
        .join(', ')}`
    );
    for (const id of ['cancel', 'retry-button', 'session-retry']) {
      assert.ok(
        measured[id].ratio >= 4.5,
        `${theme} ${id}: ${measured[id].ratio}:1 (${measured[id].ink} on ${measured[id].background})`
      );
    }
    assert.ok(measured.fill.ratio >= 3, `${theme} bar fill: ${measured.fill.ratio}:1 against its track`);
  }
});
