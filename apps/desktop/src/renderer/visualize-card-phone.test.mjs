// The Visualize card on a paired phone: what the PC publishes of a tab reaches the card as the version and the picture the PC
// shows, and the picture itself is asked for only while the card is on screen.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createVisualizeHost } from '../main/host/visualize.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { remoteVisualizeEvent } from './remote-protocol-visualize.ts';
import { useSessionCatalog } from './app-session-catalog.ts';
import { TurnChangesContext } from './TurnChangesCard.tsx';
import { ToolVisualizeCards } from './transcript-visualize-card.tsx';
import { resetVisualizeCardMemory } from './visualize-card-model.ts';
import { applyVisualizeEvent, resetVisualizePanelMemory, resyncVisualizeStates } from './visualize-store.ts';

const h = React.createElement;
const TARGET = 'C:/Temp/mockup/index.html';
const image = (text) => `data:image/png;base64,${Buffer.from(text.padStart(60, '.')).toString('base64')}`;
const openItem = {
  id: 'o1',
  kind: 'tool',
  name: 'visualize',
  args: { action: 'open', input: { targets: [TARGET], label: 'Page' } },
  result: `Showing ${TARGET} (html) in the side panel as tab v1.`,
  status: 'done',
  startedAt: 100,
  completedAt: 101,
};
const versions = (count) => Array.from({ length: count }, (_, n) => ({ n: n + 1, at: n + 1 }));

/** The tab as the PC holds it, its paths included. */
const pcTab = (extra) => ({
  id: 'v1',
  label: 'Page',
  remoteLabel: 'Page',
  revision: 1,
  cwd: 'C:/Temp',
  panes: [{ kind: 'html', label: 'index.html', target: TARGET, path: TARGET, remoteTarget: 'index.html', url: '' }],
  ...extra,
});

/** `heldBy`: the conversation whose panel holds the tab, for a card shown in a fork of it. */
async function phone(t, sessionId, { heldBy = sessionId, sessions = [] } = {}) {
  const reset = () => {
    resetVisualizeCardMemory();
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  };
  reset();
  const { dom, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Node', 'Event', 'MouseEvent', 'CustomEvent'],
    rootId: 'root',
  });
  t.after(reset);
  const watching = new Set();
  let onScreen = false;
  const tell = (observer) => observer.callback([{ isIntersecting: onScreen }]);
  dom.window.IntersectionObserver = globalThis.IntersectionObserver = class {
    constructor(callback) {
      this.callback = callback;
    }
    observe() {
      watching.add(this);
      queueMicrotask(() => watching.has(this) && tell(this));
    }
    disconnect() {
      watching.delete(this);
    }
  };
  t.after(() => delete globalThis.IntersectionObserver);

  const pictures = new Map();
  const asked = [];
  let listSessions;
  const Catalog = () => {
    useSessionCatalog(() => {});
    return null;
  };
  dom.window.mixdogDesktop = {
    subscribeSessions: (listener) => {
      listSessions = listener;
      return () => {};
    },
    visualizeCommand: async ({ action, sessionId: asks, tabId, version }) => {
      assert.deepEqual([action, asks, tabId], ['thumbnail', heldBy, 'v1']);
      asked.push(version);
      return pictures.get(version) ?? null;
    },
  };
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 10)));
  const sent = [];
  const host = createVisualizeHost(
    {
      request: async (_method, params) => sent.push(params.value),
      notify() {},
      sendBinary() {},
      handleRequest() {},
      handleNotification() {},
      servedMethods: () => [],
      onClose() {},
    },
    () => ({ execute: async () => null, snapshot: () => [] }),
    (error) => assert.fail(error)
  );
  const tile = () => document.querySelector('.transcript-visualize-tile');
  return {
    asked,
    /** The PC publishes the tab; `held`: the picture it answers for that tab's version. */
    async publish(tab, change = (value) => value) {
      const { thumbnail, thumbnailVersion, thumbnailOffline } = tab;
      if (thumbnail) pictures.set(thumbnailVersion, { thumbnail, ...(thumbnailOffline ? { thumbnailOffline } : {}) });
      await host.publish({ sessionId: heldBy, state: { sessionId: heldBy, active: 'v1', tabs: [tab] } });
      const event = remoteVisualizeEvent(change(JSON.parse(JSON.stringify(sent.at(-1)))));
      await act(async () => applyVisualizeEvent(event));
      await settle();
    },
    async scroll(into) {
      onScreen = into;
      await act(async () => [...watching].forEach(tell));
      await settle();
    },
    async mount(shownIn = sessionId) {
      await act(async () =>
        root.render(
          h(
            TurnChangesContext.Provider,
            {
              value: { sessionId: shownIn, busy: false, turnRunning: false, onOpenSessionDiff() {}, onOpenFile() {} },
            },
            h(Catalog),
            h(ToolVisualizeCards, { items: [openItem], sessionId: shownIn })
          )
        )
      );
      await settle();
      await act(async () => listSessions?.(sessions));
    },
    unmount: () => act(async () => root.render(null)),
    shown: () => [tile()?.dataset.version, tile()?.querySelector('img')?.getAttribute('src')],
  };
}

test('the card has the PC’s version and picture, asked for once it is on screen and kept over a reload', async (t) => {
  const page = await phone(t, 'phone-versions');
  await page.mount();
  await page.publish(pcTab({ version: null, versions: versions(2), thumbnail: image('two'), thumbnailVersion: 2 }));
  assert.deepEqual(page.shown(), ['2', undefined]);
  assert.deepEqual(page.asked, [], 'nothing is asked for a card off screen');
  await page.scroll(true);
  assert.deepEqual(page.shown(), ['2', image('two')]);
  assert.deepEqual(page.asked, [2]);

  await page.unmount();
  await page.mount();
  assert.deepEqual(page.shown(), ['2', image('two')]);
  assert.deepEqual(page.asked, [2], 'the kept copy');

  // A version made while the phone was away.
  await page.unmount();
  await page.publish(pcTab({ version: null, versions: versions(3), thumbnail: image('three'), thumbnailVersion: 3 }));
  await page.mount();
  assert.deepEqual(page.shown(), ['3', image('three')]);
  assert.deepEqual(page.asked, [2, 3]);
});

test('a picture the PC drew again of the same version replaces the phone’s copy', async (t) => {
  const page = await phone(t, 'phone-redrawn');
  await page.mount();
  await page.scroll(true);
  const tab = { version: null, versions: versions(1), thumbnailVersion: 1 };
  await page.publish(pcTab({ ...tab, thumbnail: image('first') }));
  assert.deepEqual(page.shown(), ['1', image('first')]);
  await page.publish(pcTab({ ...tab, thumbnail: image('again') }));
  assert.deepEqual(page.shown(), ['1', image('again')]);
  await page.publish(pcTab({ ...tab, thumbnail: image('again'), revision: 2 }));
  assert.deepEqual(page.asked, [1, 1]);
});

for (const [name, tab, version] of [
  ['a kept version', { version: null, versions: versions(1), thumbnailVersion: 1 }, 1],
  ['the live files', { thumbnailVersion: 0 }, 0],
]) {
  test(`a picture of ${name} drawn without its network is asked for once, until the PC has a whole one`, async (t) => {
    const page = await phone(t, `phone-offline-${version}`);
    await page.mount();
    await page.scroll(true);
    // The PC draws it again for each question, and a page that moves never comes out the same.
    for (let frame = 1; frame <= 4; frame += 1) {
      await page.publish(pcTab({ ...tab, thumbnail: image(`frame ${frame}`), thumbnailOffline: true }));
    }
    assert.deepEqual(page.asked, [version]);
    assert.deepEqual(page.shown(), [version ? '1' : undefined, image('frame 1')]);
    await page.unmount();
    await page.mount();
    assert.deepEqual(page.asked, [version, version], 'a card mounted again asks again');
    assert.equal(page.shown()[1], image('frame 4'));

    await page.publish(pcTab({ ...tab, thumbnail: image('whole') }));
    assert.equal(page.shown()[1], image('whole'));
    await page.unmount();
    await page.mount();
    assert.equal(page.shown()[1], image('whole'));
    assert.deepEqual(page.asked, [version, version, version]);
  });
}

test('a tab without versions, and live files not kept as one, show their own picture', async (t) => {
  const page = await phone(t, 'phone-live');
  await page.mount();
  await page.scroll(true);
  await page.publish(pcTab({ thumbnail: image('live'), thumbnailVersion: 0 }));
  assert.deepEqual(page.shown(), [undefined, image('live')]);
  const unkept = { version: null, versions: versions(1), liveUnkept: true };
  await page.publish(pcTab({ ...unkept, thumbnail: image('kept one'), thumbnailVersion: 1 }));
  assert.deepEqual(page.shown(), [undefined, undefined], 'never the kept version’s');
  await page.publish(pcTab({ ...unkept, thumbnail: image('changed'), thumbnailVersion: 0 }));
  assert.deepEqual(page.shown(), [undefined, image('changed')]);
  assert.deepEqual(page.asked, [0, 0]);
});

test('beside an older PC, which tells of neither version nor picture, the card keeps its icon and asks nothing', async (t) => {
  const page = await phone(t, 'phone-older');
  await page.mount();
  await page.scroll(true);
  await page.publish(pcTab({ versions: versions(2), thumbnail: image('two'), thumbnailVersion: 2 }), (event) => {
    for (const tab of event.state.tabs) {
      for (const key of ['versions', 'thumbnailVersion', 'thumbnailId', 'restoreAssets']) delete tab[key];
    }
    return event;
  });
  assert.deepEqual(page.shown(), [undefined, undefined]);
  assert.deepEqual(page.asked, []);
});

test('a fork’s card has the picture its conversation had when it forked, and never one of what it opened itself', async (t) => {
  const original = { id: 'phone-original', createdAt: 50 };
  const fork = { id: 'phone-fork', createdAt: 1_000, inheritedFromSessionId: original.id };
  const earlier = { id: 'phone-earlier-fork', createdAt: 60, inheritedFromSessionId: original.id };
  const sessions = [original, fork, earlier];
  const page = await phone(t, fork.id, { heldBy: original.id, sessions });
  await page.mount();
  await page.scroll(true);
  const kept = versions(2).map((version, n) => ({ ...version, turns: [{ since: 90 + n * 200, end: 200 + n * 200 }] }));
  await page.publish(
    pcTab({ version: null, versions: kept.slice(0, 1), thumbnail: image('one'), thumbnailVersion: 1 })
  );
  assert.deepEqual(page.shown(), ['1', image('one')]);
  await page.publish(pcTab({ version: null, versions: kept, thumbnail: image('two'), thumbnailVersion: 2 }));
  assert.deepEqual(page.shown(), ['1', image('one')], 'as it was when that turn ended');
  assert.deepEqual(page.asked, [1]);

  await page.mount(earlier.id);
  assert.deepEqual([page.shown(), page.asked], [[undefined, undefined], [1]]);
});
