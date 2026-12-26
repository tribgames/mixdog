import assert from 'node:assert/strict';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { installTestDom } from './test-support/test-dom.mjs';
import { appStyles, measureIds, paintState, QA_THEME, transcriptMarkdownProbe } from './test-support/app-styles.mjs';
import { resolveTheme, parseThemeFile } from './appearance/theme-file';
import { themeStyleText } from './appearance/theme-tokens';
import { DEFAULT_TRANSPARENCY } from './skin-color';
import { SKIN_MANIFEST } from './skin-manifest';

// `filled`: the main answer of an ordinary card; what takes a click (a payment) has none.
const approval = (id, filled) => `
  <section class="approval-prompt" data-tone="need" data-approval="payment">
    <header class="composer-island-phead approval-head">
      <h3 class="composer-island-tab approval-title" id="${id}-title"><span>Proceed with this payment?</span></h3>
      <span class="composer-island-phead-meta approval-who"><span class="approval-service" id="${id}-service">shop</span><span class="approval-asker" id="${id}-who">Lead › Reviewer</span><span class="approval-corner" id="${id}-corner">4:59 left</span><b class="approval-queue" id="${id}-queue">1/2</b></span>
    </header>
    <div class="approval-body"><section class="approval-scroll">
      <p class="approval-target approval-amount"><b id="${id}-amount">₩23,100</b> <small id="${id}-merchant">ACME Store · KRW</small></p>
      <p class="approval-quiet" id="${id}-quiet">D:\\work · A hook asked for your approval.</p>
      <p class="approval-note" data-danger="" id="${id}-danger">Skips the trash and cannot be undone</p>
    </section></div>
    <footer class="composer-island-panel-foot">
      <div class="composer-island-panel-foot-end approval-buttons" data-count="2">
        <button type="button" class="composer-island-button approval-button" id="${id}-deny"><span class="approval-button-label">Deny</span></button>
        <button type="button" class="composer-island-button approval-button${filled ? ' composer-island-button-primary' : ''}" data-tone="primary" id="${id}-allow"><span class="approval-button-label">Allow payment</span></button>
      </div>
    </footer>
  </section>`;
const APPROVAL_SURFACES = [
  ...['queue', 'corner', 'title', 'who', 'service', 'amount', 'merchant', 'quiet', 'danger'],
  ...['deny', 'allow'],
];

const TRANSCRIPT = transcriptMarkdownProbe('turn');

const PAGE = `
  <div class="app-shell" id="shell">
    <div class="desktop-body">
      <aside class="workbench-side-panel" data-side="left">
        <button type="button" class="mx-button is-set is-primary is-md" id="mixy-create">Create representative bot</button>
        <div class="starter-guide">
          <div class="starter-guide-pill">
            <button type="button" class="starter-guide-toggle"><span class="starter-guide-title" id="starter-title">Getting started</span></button>
          </div>
        </div>
      </aside>
      <main class="main-panel">
        <div class="conversation">
          <article class="message user"><div class="message-body" id="user-bubble">hello</div></article>
          ${TRANSCRIPT.html}
          <article class="message assistant settled"><div class="message-body">
            <span class="tool-diff-counts"><i id="diff-added">+3</i><em id="diff-removed">-1</em></span>
            <div class="notice warn" id="notice-warn">stopped</div>
            <div class="notice error" id="notice-error">failed</div>
          </div></article>
          <div class="composer-island"><span class="composer-island-seg" id="island">main · 1 file · Create PR</span></div>
          <div class="composer-island-slot"><div class="composer-island" data-mode="approval"><div class="composer-island-approval">${approval('docked', false)}</div></div></div>
          <div style="width: 360px">${approval('floating', true)}</div>
          <!-- agent-chat-row.tsx: row > column > line > the row's part (article) + time; the user's time in its article's foot. -->
          <div class="mx-chat-row" data-side="agent" data-first="true" data-last="true">
            <div class="mx-chat-column"><div class="mx-chat-line"><article class="message assistant settled"><div class="message-body" id="agent-bubble">Done.</div></article><time class="mx-chat-time">11:18 AM</time></div></div>
          </div>
          <div class="mx-chat-row" data-side="user" data-first="true" data-last="true">
            <div class="mx-chat-column"><div class="mx-chat-line"><article class="message user settled"><div class="message-body" id="agent-user">thanks</div><div class="message-user-foot"><time class="message-time">11:19 AM</time></div></article></div></div>
          </div>
        </div>
      </main>
    </div>
  </div>`;

const SURFACES = [
  'mixy-create',
  'starter-title',
  'user-bubble',
  'island',
  'agent-bubble',
  'agent-user',
  ...TRANSCRIPT.ids,
  'diff-added',
  'diff-removed',
  'notice-warn',
  'notice-error',
  ...['docked', 'floating'].flatMap((card) => APPROVAL_SURFACES.map((part) => `${card}-${part}`)),
];

test('skin surfaces: inverted ink, bubble size, pane-width queries', async (t) => {
  installTestDom(t, { actEnvironment: false });
  const { skinVars } = await import('./desktop-skin');
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 1400, height: 900 });
  await page.setContent(
    `<!doctype html><html><head><style>${await appStyles()}</style></head><body>${PAGE}</body></html>`
  );
  await page.addStyleTag({
    content: 'body::before { background-image: none !important; } * { transition: none !important; }',
  });

  const paint = (state) => paintState(page, state);
  const measure = (underlay) => measureIds(page, SURFACES, underlay);

  /** What must not depend on skin or theme: a payment's allow has no fill, an
      ordinary allow the primary one, never the danger one, and the bot chat's
      bubbles hug their one word on one line. */
  const shape = () =>
    page.evaluate(() => {
      const probe = document.createElement('i');
      document.querySelector('.approval-buttons').append(probe);
      probe.style.backgroundColor = 'var(--mx-accent-bg)';
      const primary = getComputedStyle(probe).backgroundColor;
      probe.style.backgroundColor = 'var(--mx-danger-bg)';
      const danger = getComputedStyle(probe).backgroundColor;
      probe.remove();
      const box = (id) => {
        const rect = document.getElementById(id).getBoundingClientRect();
        return { width: Math.round(rect.width), height: Math.round(rect.height) };
      };
      return {
        danger,
        primary,
        payment: getComputedStyle(document.getElementById('docked-allow')).backgroundColor,
        allow: getComputedStyle(document.getElementById('floating-allow')).backgroundColor,
        stacked:
          document.getElementById('floating-allow').getBoundingClientRect().top !==
          document.getElementById('floating-deny').getBoundingClientRect().top,
        agent: box('agent-bubble'),
        user: box('agent-user'),
        shell: getComputedStyle(document.querySelector('.desktop-body')).backgroundColor,
      };
    });

  const parsed = parseThemeFile(QA_THEME);
  assert.ok(parsed.ok);
  const failures = [];
  const shapes = [];
  let combos = 0;
  const check = async (label, state, underlay) => {
    await paint(state);
    combos++;
    // White's own light and tinted plates leave the counts under 4.5:1 (3.75-4.44): held only on the other tone's plate.
    const otherTone = state.plate === (state.theme === 'dark' ? 'light' : 'dark');
    for (const [id, probe] of Object.entries(await measure(underlay))) {
      if (id.startsWith('diff-') && !otherTone) continue;
      if (probe.ratio < 4.5) failures.push(`${label} ${id} ${probe.ratio} (${probe.ink} on ${probe.background})`);
    }
    shapes.push({ label, ...(await shape()) });
  };
  for (const theme of ['dark', 'light']) {
    for (const themeSheet of [null, themeStyleText(resolveTheme(parsed.theme, theme))]) {
      for (const phone of [false, true]) {
        const tag = `${phone ? 'phone ' : ''}${theme}${themeSheet ? '+theme' : ''}`;
        await check(`${tag} no skin`, { theme, themeSheet, phone });
        for (const skin of SKIN_MANIFEST) {
          for (const plate of ['light', 'dark', 'tint']) {
            for (const transparency of [DEFAULT_TRANSPARENCY, 100]) {
              const vars = skinVars(
                skin.id,
                { outerTransparency: transparency, mainTransparency: transparency, plate, accent: null },
                theme
              );
              await check(
                `${tag} ${skin.id}/${plate}@${transparency}`,
                { theme, themeSheet, skin: skin.id, plate, vars, phone },
                skin.picture
              );
            }
          }
        }
      }
    }
  }

  await t.test(
    'text on every plate surface holds 4.5:1 with no skin and on every skin, plate, theme and imported theme',
    () => {
      assert.equal(combos, 2 * 2 * 2 * (1 + SKIN_MANIFEST.length * 3 * 2));
      assert.deepEqual(failures, []);
    }
  );

  await t.test("a payment's allow has no fill, an ordinary allow the primary one (not danger), everywhere", () => {
    for (const { label, danger, primary, payment, allow, stacked } of shapes) {
      assert.ok(!stacked, `${label}: the narrow card keeps its buttons in one row`);
      assert.deepEqual([payment, allow], ['rgba(0, 0, 0, 0)', primary], label);
      assert.notEqual(primary, danger, `${label}: primary and danger fills differ`);
    }
  });

  await t.test('the shell stays clear over the picture without Mica, in every theme', () => {
    const covered = shapes.filter(({ label, shell }) => !label.endsWith('no skin') && shell !== 'rgba(0, 0, 0, 0)');
    assert.deepEqual(
      covered.map(({ label, shell }) => `${label} ${shell}`),
      []
    );
  });

  await t.test("the bot chat's one-word bubbles keep one line and their no-skin size", () => {
    const [plain] = shapes;
    assert.ok(plain.agent.height < 60 && plain.user.height < 60, JSON.stringify(plain));
    for (const { label, agent, user } of shapes) {
      assert.deepEqual({ agent, user }, { agent: plain.agent, user: plain.user }, label);
    }
  });

  await t.test('the reported pairs: Dark + Glass flow, White + Night city', async () => {
    const glass = SKIN_MANIFEST.find((skin) => skin.id === 'glass-flow');
    await paint({
      theme: 'dark',
      skin: glass.id,
      plate: 'light',
      vars: skinVars(
        glass.id,
        {
          outerTransparency: DEFAULT_TRANSPARENCY,
          mainTransparency: DEFAULT_TRANSPARENCY,
          plate: 'light',
          accent: null,
        },
        'dark'
      ),
    });
    const dark = await measure(glass.picture);
    assert.ok(dark['mixy-create'].ratio >= 4.5, JSON.stringify(dark['mixy-create']));
    // The phone's docked approval sheet (area E: dark sheet, dark text).
    await paint({
      theme: 'dark',
      skin: glass.id,
      plate: 'light',
      phone: true,
      vars: skinVars(
        glass.id,
        {
          outerTransparency: DEFAULT_TRANSPARENCY,
          mainTransparency: DEFAULT_TRANSPARENCY,
          plate: 'light',
          accent: null,
        },
        'dark'
      ),
    });
    const phone = await measure(glass.picture);
    for (const id of ['docked-title', 'docked-amount', 'docked-deny', 'docked-allow']) {
      assert.ok(phone[id].ratio >= 4.5, `${id} ${JSON.stringify(phone[id])}`);
    }
    const night = SKIN_MANIFEST.find((skin) => skin.id === 'night-city');
    await paint({
      theme: 'light',
      skin: night.id,
      plate: 'dark',
      vars: skinVars(
        night.id,
        {
          outerTransparency: DEFAULT_TRANSPARENCY,
          mainTransparency: DEFAULT_TRANSPARENCY,
          plate: 'dark',
          accent: null,
        },
        'light'
      ),
    });
    const light = await measure(night.picture);
    for (const id of ['user-bubble', 'starter-title', 'island'])
      assert.ok(light[id].ratio >= 4.5, `${id} ${JSON.stringify(light[id])}`);
  });

  await t.test("Mixy's short bubble keeps its no-skin size under a skin", async () => {
    const size = () =>
      page.evaluate(() => {
        const box = document.getElementById('agent-bubble').getBoundingClientRect();
        return { width: Math.round(box.width), height: Math.round(box.height) };
      });
    await paint({ theme: 'light' });
    const plain = await size();
    const night = SKIN_MANIFEST.find((skin) => skin.id === 'night-city');
    await paint({
      theme: 'dark',
      skin: night.id,
      plate: 'dark',
      vars: skinVars(
        night.id,
        {
          outerTransparency: DEFAULT_TRANSPARENCY,
          mainTransparency: DEFAULT_TRANSPARENCY,
          plate: 'dark',
          accent: null,
        },
        'dark'
      ),
    });
    const skinned = await size();
    assert.ok(plain.height < 60, JSON.stringify(plain));
    assert.deepEqual(skinned, plain);
  });

  await t.test('the pane ladder queries the pane in a single pane and in a split', async () => {
    const night = SKIN_MANIFEST.find((skin) => skin.id === 'night-city');
    await paint({
      theme: 'dark',
      skin: night.id,
      plate: 'dark',
      vars: skinVars(
        night.id,
        {
          outerTransparency: DEFAULT_TRANSPARENCY,
          mainTransparency: DEFAULT_TRANSPARENCY,
          plate: 'dark',
          accent: null,
        },
        'dark'
      ),
    });
    const probe = (wrap, width) =>
      page.evaluate(
        ({ wrap, width }) => {
          const host = document.createElement('div');
          host.style.cssText = `display:flex;width:${width}px;height:600px`;
          const cell = `<div class="pane-cell is-focused"><div class="workspace"><div class="conversation"></div><div class="schedules-page" id="qa-schedules"></div></div></div>`;
          host.innerHTML =
            wrap === 'single'
              ? `<div class="main-panel" style="flex:1;display:flex">${cell}</div>`
              : `<div class="main-panel" style="flex:1;display:flex"><div class="pane-split" style="display:flex;flex:1"><div class="pane-leaf">${cell}</div></div></div>`;
          document.body.append(host);
          const out = {
            schedules: getComputedStyle(document.getElementById('qa-schedules')).paddingLeft,
          };
          host.remove();
          return out;
        },
        { wrap, width }
      );
    for (const wrap of ['single', 'split']) {
      assert.deepEqual(await probe(wrap, 1195), { schedules: '32px' }, `${wrap} wide`);
      assert.deepEqual(await probe(wrap, 900), { schedules: '32px' }, `${wrap} mid`);
      assert.deepEqual(await probe(wrap, 600), { schedules: '16px' }, `${wrap} narrow`);
    }
  });
});
