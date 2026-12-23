import assert from 'node:assert/strict';
import test from 'node:test';
import { preparePaneFrame } from '../main/visualize/host-pane-frame.ts';
import { openPhone, wait } from './test-support/phone-sheet-browser.mjs';

const HARNESS = `
  import DOMPurify from 'dompurify';
  import { createRoot } from 'react-dom/client';
  import { useInlinePurifier } from './visualize-inline';
  import { VisualizePane } from './VisualizePane';
  import { applyVisualizeEvent } from './visualize-store';
  useInlinePurifier(DOMPurify);
  window.reports = [];
  window.show = (source, remote) => {
    // The emulated phone's user agent hides the brands its browser has.
    Object.defineProperty(navigator, 'userAgentData', { value: { brands: [{ brand: 'Chromium' }] } });
    window.mixdogDesktop = {
      visualizeCommand: async (command) => { if (command.action === 'render') window.reports.push(command.renderId); return {}; },
      ...(remote ? { visualizePaneSource: async () => { throw new Error('a picture rides the tab state'); } } : {}),
    };
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', active: 't1', tabs: [{ id: 't1', label: 'flow', revision: 0,
      panes: [{ kind: 'inline', label: 'flow', target: 'flow', url: '', renderId: 'r0', inline: { kind: 'svg', source } }] }] } });
    createRoot(document.querySelector('.workbench-side-section-body')).render(<VisualizePane sessionId="s1" active onClose={() => {}} />);
  };
`;

const picture = (style, extra = '') =>
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><style>path{stroke:red;stroke-dasharray:5}${style}</style><script>parent.postMessage('ran','*')</script><path d="M0 50H100"/>${extra}</svg>`;
const MOVING = picture('@keyframes flow{to{stroke-dashoffset:-20}}path{animation:flow 1s linear infinite}');
const TURNING = picture(
  '',
  '<rect width="20" height="20"><animateTransform attributeName="transform" type="rotate" values="0;360" dur="2s" repeatCount="indefinite"/></rect>'
);

async function show(t, source, remote) {
  const phone = await openPhone(t, HARNESS, 'visualize-moving-picture', { relay: true, isolateFrames: true });
  const { page } = phone;
  await page.evaluate(() => {
    window.heard = [];
    window.addEventListener('message', ({ data }) => window.heard.push(data));
  });
  await page.evaluate((source, remote) => window.show(source, remote), source, remote);
  await page.waitForFunction(() => window.reports.length === 1);
  const drawn = async () => {
    for (const frame of page.mainFrame().childFrames()) if (await frame.$('path').catch(() => null)) return frame;
    return null;
  };
  const end = Date.now() + 10_000;
  let frame = await drawn();
  while (!frame) {
    assert.ok(Date.now() < end, `the picture never came: ${phone.messages.join('; ')}`);
    await wait(20);
    frame = await drawn();
  }
  if (!remote) {
    // On the desktop the main process hears of the load (host.ts); this browser has none.
    const [name, url] = await frame.evaluate(() => [window.name, location.href]);
    await preparePaneFrame(
      {
        name,
        url,
        parent: { parent: null, executeJavaScript: (script) => page.evaluate(script) },
        isDestroyed: () => false,
        executeJavaScript: (script) => frame.evaluate(script),
      },
      { isPaneFrame: () => false, marksForFrame: () => [] }
    );
  }
  return { ...phone, frame };
}

/** The main-thread frames of the app's window, and of every other process, in half a second. */
async function mainFrames(page) {
  await page.tracing.start({ categories: ['cc', 'blink.user_timing'] });
  await page.evaluate(() => performance.mark('the-app'));
  await wait(500);
  const { traceEvents } = JSON.parse(new TextDecoder().decode(await page.tracing.stop()));
  const app = traceEvents.find(({ name }) => name === 'the-app').pid;
  const frames = traceEvents.filter(
    ({ name, ph }) => name === 'ProxyMain::BeginMainFrame' && (ph === 'X' || ph === 'B')
  );
  const own = frames.filter(({ pid }) => pid === app).length;
  return { app: own, elsewhere: frames.length - own };
}

for (const remote of [false, true]) {
  const where = remote ? 'on a paired device' : 'in the app window';
  test(`a shown picture that moves costs no frame of the window it is in, ${where}`, async (t) => {
    for (const [name, source] of Object.entries({ keyframes: MOVING, SMIL: TURNING })) {
      const { page, frame } = await show(t, source, remote);
      const frames = await mainFrames(page);
      t.diagnostic(`${name}: main frames in 0.5 s: ${JSON.stringify(frames)}`);
      assert.ok(frames.app <= 3, `${name}: ${JSON.stringify(frames)}`);
      const moves = await frame.evaluate(async () => {
        const at = () => [
          getComputedStyle(document.querySelector('path')).strokeDashoffset,
          document.querySelector('rect')?.getCTM().b,
        ];
        const before = at();
        await new Promise((resolve) => setTimeout(resolve, 100));
        return JSON.stringify(before) !== JSON.stringify(at());
      });
      assert.ok(moves, `${name}: it moves on`);
    }
  });

  test(`a moving picture reaches nothing of the app and runs no script of its own, ${where}`, async (t) => {
    const { page, frame } = await show(t, MOVING, remote);
    const reach = await frame.evaluate(() => {
      const tried = (read) => {
        try {
          return String(read());
        } catch (error) {
          return error.name;
        }
      };
      const script = document.createElement('script');
      script.textContent = 'window.ran = true';
      document.body.append(script);
      const button = document.createElement('button');
      button.setAttribute('onclick', 'window.ran = true');
      button.click();
      return [window.origin, tried(() => parent.document.title), tried(() => document.cookie), String(window.ran)];
    });
    assert.deepEqual(reach, ['null', 'SecurityError', 'SecurityError', 'undefined']);
    const fetched = await frame.evaluate(() =>
      fetch('https://relay.test/').then(
        () => 'answered',
        () => 'refused'
      )
    );
    assert.equal(fetched, 'refused');
    assert.ok(!(await page.evaluate(() => window.heard)).includes('ran'), 'the sanitizer still takes its script');
  });
}

test('two fingers on a moving picture zoom the panel of a paired device', async (t) => {
  const { page, touch } = await show(t, MOVING, true);
  const percent = () => page.$eval('.browser-zoom-percent span', (label) => Number.parseInt(label.textContent, 10));
  assert.equal(await percent(), 100);
  const box = await (await page.$('iframe')).boundingBox();
  const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
  const fingers = (apart) => [
    [x - apart, y],
    [x + apart, y],
  ];
  await touch('touchStart', fingers(40));
  for (const apart of [50, 60, 70, 80]) await touch('touchMove', fingers(apart));
  await touch('touchEnd', []);
  await page.waitForFunction(
    () => Number.parseInt(document.querySelector('.browser-zoom-percent span').textContent, 10) >= 195
  );
  await wait(100);
  assert.ok(Math.abs((await percent()) - 200) <= 5, `twice as far apart, twice as large: ${await percent()}%`);
});

/** A slow pinch by touch input the browser routes to the frame as a screen's (`touch` hands it over with places of its own). */
async function pinchSlowly(page) {
  const cdp = await page.createCDPSession();
  const box = await (await page.$('iframe')).boundingBox();
  const place = { x: Math.round(box.x + box.width * 0.7), y: Math.round(box.y + box.height / 4) };
  await cdp.send('Input.synthesizePinchGesture', {
    ...place,
    scaleFactor: 2,
    relativeSpeed: 60,
    gestureSourceType: 'touch',
  });
  await wait(300);
}

test('a pinch slower than one step a message zooms a moving picture as far as the fingers go', async (t) => {
  const { page } = await show(t, MOVING, true);
  await pinchSlowly(page);
  const [zoom, fingers, middles] = await page.evaluate(() => {
    const pinch = window.heard.filter((message) => message?.pinch);
    const spread = ({ sx1, sy1, sx2, sy2 }) => Math.hypot(sx1 - sx2, sy1 - sy2);
    const percent = Number.parseInt(document.querySelector('.browser-zoom-percent span').textContent, 10);
    return [percent / 100, spread(pinch.at(-1)) / spread(pinch[0]), pinch.map(({ sx1, sx2 }) => (sx1 + sx2) / 2)];
  });
  assert.ok(fingers > 1.5 && Math.abs(zoom / fingers - 1) <= 0.02, `zoomed ${zoom} for ${fingers}`);
  assert.ok(Math.max(...middles) - Math.min(...middles) <= 2, 'the fingers’ middle stays where it is on the screen');
});

test('a still picture stays in a frame of the window, opened at once', async (t) => {
  const { page } = await show(t, picture('path{transition:stroke .2s}'), false);
  assert.equal(await page.$eval('iframe', (frame) => frame.contentDocument?.querySelector('path') !== null), true);
});
