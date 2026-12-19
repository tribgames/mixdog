import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import React, { act } from 'react';
import { appStyles } from './test-support/app-styles.mjs';
import { composerLayouts, composerSnapshot } from './test-support/composer-layout.mjs';
import { mountConversation } from './test-support/conversation-mount.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const DRAFT = 'Also add the new flag';

for (const mobile of [false, true]) {
  test(`the ${mobile ? '390px phone' : 'desktop'} send disc keeps its round place and size while a turn runs`, async (t) => {
    const pane = await mountConversation(t, { rows: true, mobile });
    const { document, show, frame, type } = pane;
    const snapshot = async (lane) => {
      await show({ shown: 'sess_disc', selected: 'sess_disc', lane });
      for (let frames = 0; frames < 5; frames += 1) await frame();
      await act(async () => {});
      return composerSnapshot(document);
    };
    await show({ shown: 'sess_disc', selected: 'sess_disc' });
    for (let frames = 0; frames < 5; frames += 1) await frame();
    await type(DRAFT);
    const snapshots = { idle: await snapshot({}), running: await snapshot({ busy: true, turnId: 'turn-1' }) };
    assert.match(
      snapshots.running.region,
      /aria-keyshortcuts="Control\+Enter"/,
      'the running turn offers the other way'
    );
    const measured = await composerLayouts(t, snapshots, { mobile, draft: DRAFT });
    // A 28px desktop disc, a 44px phone touch target: the app's sheets laid it out.
    assert.deepEqual(measured.idle.send.slice(2), mobile ? [44, 44] : [28, 28]);
    const place = ({ form, field, send, actions }) => ({ form, field, send, actions });
    assert.deepEqual(place(measured.running), place(measured.idle), 'the disc, its row and the draft do not move');
  });
}

test('on a touch screen the queued-message tray rides on the prompt card by its foot alone: no action is covered', async (t) => {
  const pane = await mountConversation(t, { rows: true, mobile: true });
  const { window, document, show, frame } = pane;
  await show({ shown: 'sess_tray', selected: 'sess_tray', lane: { busy: true, turnId: 'turn-1' } });
  for (let frames = 0; frames < 5; frames += 1) await frame();
  const { region } = composerSnapshot(document);
  // The tray as it renders under a coarse primary pointer, with two messages waiting, expanded.
  const [{ createRoot }, { SteerContext }, { ComposerQueueTray }] = await Promise.all([
    import('react-dom/client'),
    import('./steer-actions.ts'),
    import('./composer-queue-tray.tsx'),
  ]);
  window.matchMedia = (query) => ({
    matches: query === '(pointer: coarse)',
    media: query,
    addEventListener() {},
    removeEventListener() {},
  });
  const held = (id) => ({
    id,
    kind: 'user',
    text: `message ${id}`,
    pending: true,
    accepted: true,
    submittedAt: 1,
    queuedBehindTurn: true,
    steer: 'held',
    queueEntry: { id, text: `message ${id}`, priority: 'later' },
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const context = {
    actions: { sendNow() {}, cancel() {}, edit() {}, retry() {} },
    draft: { current: null },
    canSendNow: true,
  };
  await act(async () =>
    root.render(
      React.createElement(
        SteerContext.Provider,
        { value: context },
        React.createElement(ComposerQueueTray, { items: [held('h1'), held('h2')] })
      )
    )
  );
  await act(async () => host.querySelector('.composer-queue-more').click());
  const tray = host.querySelector('.composer-queue');
  assert.equal(tray.hasAttribute('data-touch'), true);
  const trayMarkup = tray.outerHTML;
  await act(async () => root.unmount());
  const page = await freshPage(t);
  await page.setViewport({ width: 390, height: 700 });
  // The tray's own sheet comes with its component (composer-queue-tray.tsx).
  const traySheet = await readFile(new URL('./desktop/composer-queue.css', import.meta.url), 'utf8');
  await page.setContent(
    `<!doctype html><html data-mixdog-mobile-tabs><head><style>${await appStyles()}${traySheet}</style></head>` +
      `<body><div class="conversation" style="width:390px;height:700px;display:flex;flex-direction:column;justify-content:flex-end">${region}</div></body></html>`
  );
  const layout = await page.evaluate((trayMarkup) => {
    const form = document.querySelector('form.composer');
    form.insertAdjacentHTML('beforebegin', trayMarkup);
    const card = form.getBoundingClientRect();
    const queue = document.querySelector('.composer-queue').getBoundingClientRect();
    const actions = [...document.querySelectorAll('.composer-queue button')].map((button) => {
      const box = button.getBoundingClientRect();
      const points = [
        [box.left + 1, box.top + 1],
        [box.right - 1, box.top + 1],
        [box.left + 1, box.bottom - 1],
        [box.right - 1, box.bottom - 1],
      ];
      return {
        name: button.getAttribute('aria-label') || button.textContent,
        height: Math.round(box.height),
        reached: points.every(([x, y]) => button.contains(document.elementFromPoint(x, y))),
      };
    });
    return { actions, rides: queue.bottom > card.top, cardTop: card.top, queueBottom: queue.bottom };
  }, trayMarkup);
  assert.ok(layout.actions.length >= 4, JSON.stringify(layout.actions));
  for (const action of layout.actions) {
    assert.ok(action.height >= 44, `${action.name}: a 44px target, not ${action.height}px`);
    assert.ok(action.reached, `${action.name}: the card covers none of it`);
  }
  assert.ok(layout.rides, `the card covers the tray's foot (${layout.cardTop} < ${layout.queueBottom})`);
});
