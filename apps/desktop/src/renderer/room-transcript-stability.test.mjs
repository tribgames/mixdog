// A group room's transcript while bots talk: the transient typing row and quiet
// passes must neither yank a reading user to the bottom nor shake the rows.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><div id="root"></div></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { useConversationFollowEffects } = await import('./use-conversation-follow-effects.ts');

const speechItem = (id, speaker = 'rel') => ({
  kind: 'notice',
  id,
  text: id,
  room: { kind: 'speech', speaker, name: speaker },
});
const typingItem = (id, speaker = 'rel') => ({ kind: 'notice', id, room: { kind: 'typing', speaker, name: speaker } });
const userItem = (id) => ({ kind: 'user', id, text: id });

function mountFollow(items, onScrollToEnd, onArm) {
  const host = document.getElementById('root');
  const root = createRoot(host);
  const scrollToEndRef = { current: onScrollToEnd };
  const viewport = { current: null };
  const Probe = ({ settledItems, windowGeneration }) => {
    useConversationFollowEffects({
      armFollow: onArm,
      following: false,
      scrollToEndRef,
      transcriptRows: settledItems,
      transcriptSessionKey: 'room:1',
      viewport,
      windowGeneration,
    });
    return null;
  };
  const render = (settledItems, windowGeneration) =>
    act(async () => root.render(React.createElement(Probe, { settledItems, windowGeneration })));
  return { render, unmount: () => act(async () => root.unmount()), items };
}

test('fewer room rows without a generation change keep the reader paused; a history reset returns to the live tail', async () => {
  let scrolled = 0;
  let armed = 0;
  const full = [userItem('u1'), speechItem('s1'), speechItem('s2'), typingItem('room-typing-a')];
  const view = mountFollow(
    full,
    () => (scrolled += 1),
    () => (armed += 1)
  );
  await view.render(full, 0);
  armed = 0;
  await view.render([userItem('u1'), speechItem('s2')], 0);
  assert.equal(scrolled, 0);
  assert.equal(armed, 0);
  await view.render([userItem('u1')], 1);
  assert.equal(scrolled, 1);
  assert.equal(armed, 1);
  await view.unmount();
});
