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
      const at = () =>
        frame.evaluate(() =>
          JSON.stringify([
            getComputedStyle(document.querySelector('path')).strokeDashoffset,
            document.querySelector('rect')?.getCTM().b,
          ])
        );
      const before = await at();
      const end = Date.now() + 10_000;
      while ((await at()) === before) {
        assert.ok(Date.now() < end, `${name}: it moves on`);
        await wait(20);
      }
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
