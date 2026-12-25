// What a conversation opens outside its own window opens in the main one, as if that window's own conversation had asked.
import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from '../test-support/test-dom.mjs';

async function setup(t) {
  const { window } = installTestDom(t, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'localStorage', 'CustomEvent'],
  });
  const told = [];
  const requests = await import('./conversation-requests.ts');
  const calls = [];
  const handlers = new Proxy({}, { get: (_, name) => (detail) => calls.push([name, detail]) });
  /** The main window hears what was told so far; the separate one no longer listens on this page. */
  const answer = (part = { kind: 'conversation', sessionId: 'chat' }) => {
    const heard = new Set();
    const on = (listener) => {
      heard.add(listener);
      return () => heard.delete(listener);
    };
    const stop = requests.answerConversationRequests({ on }, handlers);
    const [hear] = heard;
    for (const message of told.splice(0)) hear({ type: 'message', part, message: structuredClone(message) });
    stop();
  };
  return { window, told, tell: (message) => told.push(message), calls, answer, ...requests };
}

test('an event for the app shell reaches the main window whole, and only one it knows is let through', async (t) => {
  const { window, told, tell, answer, forwardShellRequests } = await setup(t);
  const { OPEN_SESSION_LINK_EVENT } = await import('../session-link-events.ts');
  const stop = forwardShellRequests(tell);
  window.dispatchEvent(new window.CustomEvent(OPEN_SESSION_LINK_EVENT, { detail: { sessionId: 'other' } }));
  stop();
  window.dispatchEvent(new window.CustomEvent(OPEN_SESSION_LINK_EVENT, { detail: { sessionId: 'late' } }));
  assert.equal(told.length, 1);

  const seen = [];
  window.addEventListener(OPEN_SESSION_LINK_EVENT, (event) => seen.push(event.detail));
  window.addEventListener('made-up', () => seen.push('made-up'));
  told.push({ name: 'event', detail: { type: 'made-up', detail: null } });
  answer();
  assert.deepEqual(seen, [{ sessionId: 'other' }]);
});

test('a page the user asks for opens in the main window; one an agent asks for is not sent twice', async (t) => {
  const { told, tell, answer, forwardShellRequests } = await setup(t);
  const { onBrowserPageRevealRequested, revealBrowserPane } = await import('../browser-page-request.ts');
  const stop = forwardShellRequests(tell);
  revealBrowserPane('chat');
  stop();
  assert.deepEqual(told, [{ name: 'reveal-browser', detail: { sessionId: 'chat' }, raise: true }]);
  const shown = [];
  const off = onBrowserPageRevealRequested((request) => shown.push(request.sessionId));
  answer();
  off();
  assert.deepEqual(shown, ['chat']);
});

test('each named request finds its handler, and another kind of part none', async (t) => {
  const { tell, calls, answer, askMainWindow } = await setup(t);
  askMainWindow(tell, 'open-file', { sessionId: 'chat', project: 'C:/work', rel: 'a.ts', line: 4 });
  askMainWindow(tell, 'open-settings', { section: null });
  answer();
  assert.deepEqual(calls.splice(0), [
    ['open-file', { sessionId: 'chat', project: 'C:/work', rel: 'a.ts', line: 4 }],
    ['open-settings', { section: null }],
  ]);
  askMainWindow(tell, 'open-sessions', {});
  answer({ kind: 'file' });
  assert.deepEqual(calls, []);
});
