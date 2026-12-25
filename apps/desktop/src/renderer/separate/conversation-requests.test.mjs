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

test('a command for the terminal goes to the main window only while the terminal stands elsewhere', async (t) => {
  const { window, told, tell, forwardShellRequests } = await setup(t);
  window.mixdogDesktop = { separate: { self: { part: { kind: 'conversation', sessionId: 'chat' } } } };
  const { requestTerminalCommand } = await import('../terminal-command-request.ts');
  const stop = forwardShellRequests(tell);
  requestTerminalCommand('chat', 'ls');
  assert.deepEqual(told, []);
  window.localStorage.setItem('mixdog.desktop.panels-away.v1', JSON.stringify({ chat: ['terminal'] }));
  requestTerminalCommand('chat', 'pwd');
  stop();
  assert.equal(told.length, 1);
  const [{ name, detail }] = told;
  assert.equal(name, 'reveal-terminal');
  assert.equal(detail.input.length, 2, 'with what was typed for it and not taken');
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

test('a change its agent made to the settings is heard in the main window as one of its own lanes', async (t) => {
  const { told, tell, answer, askMainWindow } = await setup(t);
  window.mixdogDesktop = {};
  const { subscribeSetupLanes } = await import('./setup-lanes.ts');
  const heard = [];
  const stop = subscribeSetupLanes((update) => heard.push(update));
  const lane = { setupUiRequest: null, setupChanged: { action: 'save_provider', seq: 3 } };
  askMainWindow(tell, 'setup-lane', { sessionId: 'chat', lane });
  assert.equal(told[0].raise === true, false);
  answer();
  stop();
  assert.deepEqual(heard, [{ sessionId: 'chat', snapshot: lane }]);
});

test('the choices of a new task in the window reach the main one without bringing it to the front', async (t) => {
  const { told, tell, calls, answer, askMainWindow } = await setup(t);
  askMainWindow(tell, 'open-settings', { section: null });
  const prefs = { workflow: { id: 'w' } };
  askMainWindow(tell, 'stage-draft', { draftId: 'd1', prefs });
  assert.deepEqual(
    told.map(({ raise }) => raise === true),
    [true, false]
  );
  answer();
  assert.deepEqual(calls.at(-1), ['stage-draft', { draftId: 'd1', prefs }]);
});
