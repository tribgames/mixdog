import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { installTestDom } from './test-support/test-dom.mjs';

test('the pet follows what Mixy does, and a reply streaming in that chat renders nothing for it', async (t) => {
  const { window, root } = installTestDom(t, { rootId: 'root', expose: ['Event', 'HTMLElement', 'MutationObserver'] });
  const published = [];
  window.mixdogDesktop = {
    getDesktopPetConfig: async () => ({ enabled: true, pinned: true, keepAbove: false, collapsed: false, scale: 100 }),
    subscribeDesktopPetConfig: () => () => {},
    publishDesktopPet: (state) => published.push(state.bubble),
    publishDesktopPetComposer: () => {},
    publishDesktopPetTheme: () => {},
    publishDesktopPetLayers: () => {},
  };
  const publisher = await import('./desktop-pet-publisher');
  publisher.resetDesktopPetConfigForTests();
  publisher.resetDesktopPetSeenForTests();
  const sessionId = publisher.DESKTOP_PET_SESSION_ID;
  defaultSessionLaneStore.setShownSessionIds([sessionId]);
  t.after(() => {
    publisher.resetDesktopPetConfigForTests();
    publisher.resetDesktopPetSeenForTests();
    defaultSessionLaneStore.setShownSessionIds([]);
  });
  const items = [{ id: 'u1', kind: 'user', text: 'Go' }];
  const publish = (lane) =>
    act(async () => {
      defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, items, ...lane } });
      await new Promise((resolve) => setTimeout(resolve, 40));
    });
  const streaming = (text) => ({
    busy: true,
    streamingTail: { id: 'a1', kind: 'assistant', text },
    spinner: { active: true, startedAt: 1, outputTokens: text.length },
  });
  await publish({ busy: false });
  await act(async () => root.render(React.createElement(publisher.DesktopPetPublisher)));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 40)));
  assert.deepEqual(published.at(-1), { kind: 'idle' });

  await publish(streaming('Hello'));
  assert.deepEqual(published.at(-1), { kind: 'working' });
  resetRenderCount();
  await publish(streaming('Hello world'));
  await publish(streaming('Hello world, again'));
  assert.equal(renderCount().names.PetPublish, undefined, 'the streamed words');

  const approval = { id: 'ask-1', kind: 'question', toolCallId: 'q' };
  await publish({ ...streaming('Hello world, again'), toolApproval: approval });
  assert.equal(published.at(-1).kind, 'approval');
  await publish(streaming('Hello world, again'));
  assert.deepEqual(published.at(-1), { kind: 'working' });

  const reply = { id: 'a1', kind: 'assistant', text: 'All done.' };
  await publish({ busy: false, items: [...items, reply, { id: 't1', kind: 'turndone', at: Date.now() }] });
  assert.equal(published.at(-1).kind, 'reply');
  assert.equal(published.at(-1).text, 'All done.');
});
