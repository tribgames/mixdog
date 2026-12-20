import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

// A phone menu over the scrim, led by its grip, in the markup of the app's sheet kinds (`variant`). With `exitMs` it
// stays mounted that long after its close, marked data-state="closing", as the model sheet does; without it, it unmounts
// at the close, as most menus do. `submenu` stacks a level over it with no close entry of its own, as SubmenuPanel
// does; `orphan` registers no close entry at all.
const ENTRY = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { PhoneSheetHead, usePhoneSheet } from './phone-sheet.tsx';
  const h = React.createElement;
  const flyout = (className) => ({ className: 'route-sheet-flyout ' + className, 'data-placement': 'above', 'data-state': 'open' });
  // ComposerRouteChoices, the studio popovers (StudioDurationChip, StudioPriceCheck) and StudioModelSelect.
  const VARIANTS = {
    menu: { className: 'mx-menu' },
    routeChoices: flyout('composer-route-choices'),
    studioPopover: flyout('studio-popover'),
    studioModel: { ...flyout('route-sheet-flyout--model model-catalog-panel'), tall: true },
  };
  const rows = () =>
    Array.from({ length: 5 }, (_, index) =>
      h('button', { key: index, type: 'button', className: 'mx-menu-item', role: 'menuitem' }, 'Row ' + index)
    );
  function Sheet({ variant = 'menu', tall, exitMs, submenu, orphan }) {
    const [open, setOpen] = React.useState(true);
    const [closing, setClosing] = React.useState(false);
    const [level, setLevel] = React.useState(Boolean(submenu));
    window.reopenSheet = () =>
      flushSync(() => {
        setOpen(true);
        setClosing(false);
      });
    window.backSubmenu = () => flushSync(() => setLevel(false));
    const phone = usePhoneSheet(open && !orphan, () => {
      setOpen(false);
      if (!exitMs) return;
      setClosing(true);
      setTimeout(() => setClosing(false), exitMs);
    });
    if (!open && !closing) return null;
    const { tall: tallKind, ...markup } = VARIANTS[variant];
    return h(
      React.Fragment,
      null,
      h(
        'div',
        {
          id: 'sheet',
          role: 'menu',
          ...markup,
          ...(exitMs ? { 'data-state': closing ? 'closing' : 'open' } : {}),
          'data-phone-sheet': phone ? (tall || tallKind ? 'tall' : '') : undefined,
        },
        h(PhoneSheetHead, { title: 'Menu' }),
        ...rows()
      ),
      open &&
        level &&
        h(
          'div',
          { id: 'submenu', className: 'mx-menu', role: 'menu', 'data-phone-sheet': phone ? '' : undefined },
          h(PhoneSheetHead, { title: 'More', onBack: () => setLevel(false) }),
          ...rows()
        )
    );
  }
  const root = createRoot(document.getElementById('root'));
  let mounts = 0;
  window.mountSheet = (props) => flushSync(() => root.render(h(Sheet, { key: ++mounts, ...props })));
`;

const PROBES = `
  window.nextFrame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
  window.snap = () => {
    const sheet = document.getElementById('sheet');
    const scrim = document.querySelector('.mx-sheet-scrim');
    return {
      now: performance.now(),
      top: sheet ? sheet.getBoundingClientRect().top : null,
      expanded: sheet ? sheet.hasAttribute('data-sheet-expanded') : null,
      submenu: Boolean(document.getElementById('submenu')),
      scrim: !scrim || scrim.hidden ? 0 : Number(getComputedStyle(scrim).opacity),
      // What a drag leaves on the page: none of it may outlast the drag's end.
      marks: [
        ...[...document.querySelectorAll('[data-sheet-leaving]')].map((node) => node.id + ' leaving'),
        ...(scrim?.hasAttribute('data-leaving') ? ['scrim leaving'] : []),
        ...(sheet?.style.translate ? ['translate ' + sheet.style.translate] : []),
        ...(sheet?.style.height ? ['height ' + sheet.style.height] : []),
      ],
    };
  };
  // A sheet's entry and exit keep their end state (fill both), so only running animations count as motion.
  const running = () => document.getAnimations().filter((animation) => animation.playState === 'running');
  window.settle = async () => {
    let still = 0;
    let last = null;
    while (still < 3) {
      await nextFrame();
      await Promise.all(running().map((animation) => animation.finished.catch(() => {})));
      const now = JSON.stringify({ ...snap(), now: 0 });
      still = now === last && !running().length ? still + 1 : 0;
      last = now;
    }
  };
  // Samples every frame from the release of the press until everything rests.
  window.arm = () => {
    window.frames = [];
    window.released = null;
    window.addEventListener('pointerup', () => (window.released ??= snap()), { capture: true, once: true });
    let raf = 0;
    const step = () => {
      if (window.released) window.frames.push(snap());
      raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    window.disarm = () => cancelAnimationFrame(raf);
  };
`;

let bundles;
function buildBundles() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  bundles ??= Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents: '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'phone-sheet-dismiss.css',
      bundle: true,
      write: false,
      loader: {
        '.woff': 'dataurl',
        '.woff2': 'dataurl',
        '.ttf': 'dataurl',
        '.svg': 'dataurl',
        '.jpg': 'dataurl',
        '.png': 'dataurl',
      },
    }),
    build({
      stdin: { resolveDir, loader: 'tsx', contents: ENTRY },
      bundle: true,
      write: false,
      format: 'iife',
      platform: 'browser',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
      logLevel: 'error',
    }),
  ]);
  return bundles;
}

async function launch(t, props = {}) {
  const [styles, script] = await buildBundles();
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 390, height: 844, isMobile: true, hasTouch: true });
  await page.setContent(
    '<!doctype html><html data-mixdog-mobile-tabs><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><div id="root"></div></body></html>'
  );
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: script.outputFiles[0].text });
  await page.addScriptTag({ content: PROBES });
  // The motion plays at a quarter of its speed so a loaded machine still paints several frames of it.
  const cdp = await page.createCDPSession();
  await cdp.send('Animation.enable');
  await cdp.send('Animation.setPlaybackRate', { playbackRate: 0.25 });
  await page.evaluate((props) => mountSheet(props), props);
  await page.evaluate(() => settle());
  t.after(() => assert.deepEqual(errors, []));
  return page;
}

/** Drags a grip by `dy` and lets go, returning the state at the release, every frame after it until the motion rests,
 *  and the resting state. `cancel` cancels the press instead; `releaseAt` lets go at that offset with no move there
 *  first; `during` runs in the page two frames after the release. */
async function drag(page, dy, { cancel = false, head = '#sheet > .mx-sheet-head', releaseAt, during } = {}) {
  const at = await page.evaluate((selector) => {
    const box = document.querySelector(selector).getBoundingClientRect();
    return { x: box.left + box.width / 2, y: box.top + box.height / 2 };
  }, head);
  await page.mouse.move(at.x, at.y);
  await page.mouse.down();
  await page.mouse.move(at.x, at.y + dy, { steps: 8 });
  await page.evaluate(() => arm());
  const synthetic = cancel || releaseAt !== undefined;
  if (synthetic) {
    await page.evaluate(
      (selector, type, clientY) => {
        window.released = snap();
        document
          .querySelector(selector)
          .dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, pointerType: 'mouse', clientY }));
      },
      head,
      cancel ? 'pointercancel' : 'pointerup',
      at.y + (releaseAt ?? dy)
    );
  } else {
    await page.mouse.up();
  }
  if (during) await page.evaluate(`(async () => { await nextFrame(); await nextFrame(); (${during})(); })()`);
  if (synthetic) await page.mouse.up();
  await page.evaluate(() => settle());
  return page.evaluate(() => {
    disarm();
    return { released: window.released, frames: window.frames, rest: snap() };
  });
}

function assertDismissedInOneMotion(run, label) {
  const { released, frames, rest } = run;
  const onScreen = frames.filter((frame) => frame.top !== null && frame.top < 844);
  assert.ok(released.top > 0, `${label}: the sheet was dragged`);
  for (const [index, frame] of onScreen.entries()) {
    const previous = index ? onScreen[index - 1].top : released.top;
    assert.ok(frame.top >= previous - 0.5, `${label}: frame ${index} never moves back up (${previous} -> ${frame.top})`);
  }
  const between = onScreen.filter((frame) => frame.top > released.top + 0.5);
  assert.ok(between.length >= 2, `${label}: the sheet slides on from the finger over several frames (${between.length})`);
  for (const frame of between) {
    assert.ok(frame.scrim > 0 && frame.scrim < 1, `${label}: the scrim fades while the sheet slides (${frame.scrim})`);
  }
  for (let index = 1; index < frames.length; index++) {
    assert.ok(frames[index].scrim <= frames[index - 1].scrim + 0.001, `${label}: the scrim never brightens again`);
  }
  assert.deepEqual([rest.top, rest.scrim, rest.marks], [null, 0, []], `${label}: the sheet and scrim are gone, unmarked`);
}

for (const variant of ['menu', 'routeChoices', 'studioPopover', 'studioModel']) {
  test(`${variant}: a drag past the threshold carries the sheet on off screen, the scrim fading with it`, async (t) => {
    const page = await launch(t, { variant });
    assert.equal((await page.evaluate(() => snap())).scrim, 1);
    assertDismissedInOneMotion(await drag(page, 150), variant);
  });
}

test('a sheet with its own exit is not snapped back to rest before it leaves', async (t) => {
  const page = await launch(t, { exitMs: 400 });
  const run = await drag(page, 150);
  await page.waitForFunction(() => !document.getElementById('sheet'));
  assertDismissedInOneMotion({ ...run, rest: await page.evaluate(() => snap()) }, 'a sheet with an exit');
});

test('a tall sheet dragged up then let go far below, reopened during its exit, comes back clean', async (t) => {
  const page = await launch(t, { tall: true, exitMs: 5000 });
  const open = await page.evaluate(() => snap());
  const { rest: left } = await drag(page, -60, { releaseAt: 150 });
  assert.ok(left.top >= 844, 'the sheet is off screen, still mounted for its exit');
  await page.evaluate(async () => {
    reopenSheet();
    await settle();
  });
  const back = await page.evaluate(() => snap());
  assert.deepEqual([back.top, back.scrim, back.marks], [open.top, 1, []]);
});

for (const [label, during] of [
  ['runs no exit', null],
  ['has its exit cut short', () => (document.getElementById('sheet').style.display = 'none')],
  ['stops being a phone sheet mid-leave', () => document.documentElement.removeAttribute('data-mixdog-mobile-tabs')],
]) {
  test(`a dragged-away sheet that ${label} still closes, unmarked`, async (t) => {
    const page = await launch(t);
    if (!during) await page.addStyleTag({ content: '#sheet[data-sheet-leaving] { animation: none !important; }' });
    const { rest } = await drag(page, 150, { during: during ?? undefined });
    assert.deepEqual([rest.top, rest.scrim, rest.marks], [null, 0, []]);
  });
}

test('a submenu level taken back mid-leave leaves the menu under it open over its scrim', async (t) => {
  const page = await launch(t, { submenu: true });
  const open = await page.evaluate(() => snap());
  const { rest } = await drag(page, 150, { head: '#submenu > .mx-sheet-head', during: () => backSubmenu() });
  assert.deepEqual([rest.submenu, rest.top, rest.scrim, rest.marks], [false, open.top, 1, []]);
});

test('a sheet with no close entry springs back from a drag past the threshold', async (t) => {
  const page = await launch(t, { orphan: true });
  const open = await page.evaluate(() => snap());
  const { rest } = await drag(page, 150);
  assert.deepEqual([rest.top, rest.marks], [open.top, []]);
});

for (const cancel of [false, true]) {
  test(`${cancel ? 'a cancelled drag' : 'a drag short of the threshold'} springs back to rest`, async (t) => {
    const page = await launch(t);
    const restTop = (await page.evaluate(() => snap())).top;
    const { released, frames, rest } = await drag(page, cancel ? 150 : 60, { cancel });
    assert.ok(released.top > restTop + 40, 'the sheet was dragged');
    for (const [index, frame] of frames.entries()) {
      const previous = index ? frames[index - 1].top : released.top;
      assert.ok(frame.top <= previous + 0.5, `frame ${index} never moves down`);
      assert.equal(frame.scrim, 1, `frame ${index}: the scrim stays`);
    }
    const between = frames.filter((frame) => frame.top < released.top - 0.5 && frame.top > restTop + 0.5);
    assert.ok(between.length >= 2, `the sheet springs back over several frames (${between.length})`);
    assert.deepEqual([rest.top, rest.marks], [restTop, []], 'the sheet comes to rest open');
  });
}

test('a drag down an expanded tall sheet collapses it and keeps it open', async (t) => {
  const page = await launch(t, { tall: true });
  await drag(page, -60);
  assert.equal((await page.evaluate(() => snap())).expanded, true, 'a drag up expands it');
  const { rest } = await drag(page, 150);
  assert.ok(rest.top !== null && rest.expanded === false && rest.scrim === 1, 'collapsed, still open');
  assertDismissedInOneMotion(await drag(page, 150), 'the collapsed tall sheet');
});

test('reduced motion dismisses at once', async (t) => {
  const page = await launch(t);
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const { released, frames, rest } = await drag(page, 150);
  const shown = frames.filter((frame) => frame.top !== null);
  for (const frame of shown) assert.ok(frame.top >= released.top - 0.5, 'never snapped back');
  assert.ok(shown.length <= 4, `gone within a few frames (${shown.length})`);
  assert.deepEqual([rest.top, rest.scrim, rest.marks], [null, 0, []]);
});
