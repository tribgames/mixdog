// A conversation read in a window of its own is read: the main window marks nothing of it unread while it is.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { useUnreadSessions } from '../app-unread-sessions.ts';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useEngagedSession } from './engaged-sessions.ts';

const running = {
  id: 'chat',
  preview: '',
  title: 'Chat',
  updatedAt: 1,
  messageCount: 1,
  readMessageCount: 0,
  cwd: 'C:/work',
  classification: 'task',
  projectPath: null,
  working: true,
};
const settled = { ...running, messageCount: 3, working: false };

/** Every open channel but the sender hears a message, as between the app's windows. */
function channels() {
  const open = new Set();
  return class {
    constructor() {
      open.add(this);
    }
    postMessage(data) {
      for (const other of [...open]) if (other !== this) other.onmessage?.({ data: structuredClone(data) });
    }
    close() {
      open.delete(this);
    }
  };
}

function setup(t) {
  const { window, document, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
  });
  // The page whose code runs next has the focus, or not.
  const page = { focused: true };
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
  Object.defineProperty(document, 'hasFocus', { configurable: true, value: () => page.focused });
  window.BroadcastChannel = channels();
  const marked = [];
  const mounted = new Set();
  t.after(async () => {
    for (const unmount of [...mounted]) await unmount();
    restore();
  });
  window.mixdogDesktop = {
    markSessionRead: async (...mark) => {
      marked.push(mark);
      return true;
    },
  };
  const mount = async (Component) => {
    const root = createRoot(document.body.appendChild(document.createElement('div')));
    await act(async () => root.render(React.createElement(Component)));
    const unmount = async () => {
      mounted.delete(unmount);
      await act(async () => root.unmount());
    };
    mounted.add(unmount);
    return unmount;
  };
  return { window, page, marked, mount };
}

/** The main window's marks, with no pane that shows the conversation. */
function mainMarks() {
  const api = {};
  function Main() {
    Object.assign(api, useUnreadSessions({ viewedSessionRef: useRef('') }));
    return null;
  }
  return { api, Main };
}

function Own() {
  useEngagedSession('chat');
  return null;
}

test('a turn that ends in the focused window of its own leaves no dot in the main window, nor a second mark', async (t) => {
  const { window, page, marked, mount } = setup(t);
  const { api, Main } = mainMarks();
  await mount(Main);
  await mount(Own);

  page.focused = false;
  await act(async () => api.reconcileUnreadSessions([running]));
  await act(async () => api.reconcileUnreadSessions([settled]));
  assert.deepEqual([...api.unreadSessionIds], []);
  assert.deepEqual(marked, []);

  // The user turns to another app: what ends now is unread here as well.
  window.dispatchEvent(new window.Event('blur'));
  await act(async () => api.reconcileUnreadSessions([{ ...settled, working: true }]));
  await act(async () => api.reconcileUnreadSessions([{ ...settled, messageCount: 5 }]));
  assert.deepEqual([...api.unreadSessionIds], ['chat']);
});

test('a main window opened beside it asks what is read, and a window that closes reads no more', async (t) => {
  const { page, mount } = setup(t);
  const { api, Main } = mainMarks();
  const close = await mount(Own);
  await mount(Main);
  page.focused = false;
  await act(async () => api.reconcileUnreadSessions([running]));
  await act(async () => api.reconcileUnreadSessions([settled]));
  assert.deepEqual([...api.unreadSessionIds], []);

  await close();
  await act(async () => api.reconcileUnreadSessions([{ ...settled, working: true }]));
  await act(async () => api.reconcileUnreadSessions([{ ...settled, messageCount: 5 }]));
  assert.deepEqual([...api.unreadSessionIds], ['chat']);
});

test('its own window tells the core once what was read, and leaves the stored counts to the main window', async (t) => {
  const { window, marked, mount } = setup(t);
  const api = {};
  await mount(function Separate() {
    const viewed = useRef('chat');
    Object.assign(api, useUnreadSessions({ viewedSessionRef: viewed, separate: true }));
    return null;
  });
  await act(async () => api.reconcileUnreadSessions([running]));
  await act(async () => api.reconcileUnreadSessions([settled]));
  await act(async () => api.reconcileUnreadSessions([settled]));
  assert.deepEqual(marked.filter(([, count]) => count === 3).length, 1);
  assert.equal(window.localStorage.getItem('mixdog.desktop.session-seen-counts'), null);
});
