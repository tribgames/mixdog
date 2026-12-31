import assert from 'node:assert/strict';
import test from 'node:test';
import { openPhone, wait } from './test-support/phone-sheet-browser.mjs';

const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { VisualizePane } from './VisualizePane';
  import { applyVisualizeEvent } from './visualize-store';
  import { visualizeFeedbackFor } from './visualize-feedback-store';
  const frames = () => [...document.querySelectorAll('[data-visualize-pane] iframe')];
  const told = [];
  window.addEventListener('message', ({ data, source }) => {
    if (data?.options) told[frames().findIndex((frame) => frame.contentWindow === source)] = data.options;
  });
  window.look = () => ({
    active: navigator.userActivation.isActive,
    focus: document.activeElement.id,
    queued: visualizeFeedbackFor('s1').choices.map(({ pane, group, choice }) => [pane, group, choice].join(' ')),
    pages: frames().map((frame, index) => {
      const { left, top } = frame.getBoundingClientRect();
      return { left, top, options: told[index] ?? null };
    }),
  });
  window.show = (pages, desktop) => {
    window.mixdogDesktop = {
      visualizeCommand: async () => ({}),
      visualizePaneSource: async (sessionId, tabId, index) => ({ kind: 'html', srcdoc: pages[index] }),
      ...desktop,
    };
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', active: 't1', tabs: [{ id: 't1', label: 'options', revision: 0,
      panes: pages.map((_, index) => ({ kind: 'html', label: 'p' + index, target: 'p' + index + '.html', url: '' })) }] } });
    createRoot(document.querySelector('.workbench-side-section-body')).render(<VisualizePane sessionId="s1" active onClose={() => {}} />);
  };
`;

/** It picks an option by itself as it loads, and tells where its options are and which it shows as picked. */
const PAGE = `<!doctype html><body style="margin:0"><style>[data-choice]{display:block;height:50px}</style>
  <label data-choice="a" data-choice-group="layout"><input type="radio">A</label>
  <div data-choice="b" data-choice-group="layout">B</div>
  <button data-choice="dark" data-choice-group="theme">Dark</button>
  <script>
    window.addEventListener('load', () => {
      document.querySelector('div').click();
      setInterval(() => parent.postMessage({ options: [...document.querySelectorAll('[data-choice]')].map((node) => {
        const { left, top, width, height } = node.getBoundingClientRect();
        return { choice: node.dataset.choice, on: node.hasAttribute('data-choice-selected'), x: left + width / 2, y: top + height / 2 };
      }) }, '*'), 20);
    });
  </script>`;

async function open(t) {
  // The frame has a process of its own, as in Chrome; in a WebView it shares the app's.
  const { page, touch } = await openPhone(t, HARNESS, 'phone-visualize-choice', { relay: true, isolateFrames: true });
  const cdp = await page.createCDPSession();
  // Puppeteer's own `evaluate`, and `tap` with it, counts as a gesture of the user; this does not.
  const look = async () => {
    const answer = await cdp.send('Runtime.evaluate', { expression: 'window.look()', returnByValue: true });
    return answer.result.value;
  };
  const until = async (met, what) => {
    const end = Date.now() + 10_000;
    for (;;) {
      const seen = await look();
      if (met(seen)) return seen;
      assert.ok(Date.now() < end, `${what}: ${JSON.stringify(seen)}`);
      await wait(20);
    }
  };
  const tap = async (at, choice, queued, what) => {
    const { left, top, options } = (await look()).pages[at];
    const { x, y } = options.find((option) => option.choice === choice);
    await touch('touchStart', [[left + x, top + y]]);
    await touch('touchEnd', []);
    return until((seen) => JSON.stringify(seen.queued) === JSON.stringify(queued), what);
  };
  return { page, until, tap };
}

/** What each page shows as picked; null until it has told. */
const shown = ({ pages }) =>
  JSON.stringify(pages.map(({ options }) => options?.filter(({ on }) => on).map(({ choice }) => choice)));

test('a phone: a tap picks at once, a second one takes it back, and a pick the page makes by itself is refused', async (t) => {
  const { page, until, tap } = await open(t);
  // Stands for the tap that opens the panel: the app is active while its pages load.
  await page.evaluate((html) => window.show([html, html]), PAGE);
  const opened = await until((seen) => shown(seen) === '[[],[]]', 'the pages’ own marks are taken back');
  assert.deepEqual([opened.active, opened.queued], [true, []], 'nothing is picked by a page alone');

  await until(({ active }) => !active, 'the activation of that tap ends');
  await tap(0, 'a', ['0 layout a'], 'a tap on a label');
  await tap(0, 'dark', ['0 layout a', '0 theme dark'], 'another group of the page');
  await tap(0, 'b', ['0 theme dark', '0 layout b'], 'another option of a group');
  await tap(1, 'b', ['0 theme dark', '0 layout b', '1 layout b'], 'the page beside it');
  await tap(0, 'b', ['0 theme dark', '1 layout b'], 'a second tap takes it back');
  await until((seen) => shown(seen) === '[["dark"],["b"]]', 'the pages show what is picked');
});

test('a touchscreen PC: a tap on a page that cancels its press picks, and the composer keeps the focus', async (t) => {
  const { page, until, tap } = await open(t);
  const cancels = `${PAGE}<script>for (const type of ['pointerdown', 'mousedown'])
    window.addEventListener(type, (event) => event.preventDefault());</script>`;
  await page.evaluate((html) => {
    document.body.insertAdjacentHTML('beforeend', '<textarea id="composer"></textarea>');
    document.getElementById('composer').focus();
    // Main, which hears no finger in the page.
    window.show([html], { visualizeConsumeGesture: async () => false });
  }, cancels);
  await until((seen) => shown(seen) === '[[]]' && !seen.active, 'the page stands and the app rests');
  const picked = await tap(0, 'b', ['0 layout b'], 'a finger');
  assert.equal(picked.focus, 'composer');
  await tap(0, 'b', [], 'a second one');
});
