import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';

import {
  attachWindowIdleReclaim,
  createIdleReclaim,
  createWindowIdleReclaims,
  purgeRendererMemory,
} from './idle-reclaim.ts';

// The release is a pure logic timer, so the tests drive it with mock timers
// instead of sleeping on the real clock.
const elapse = (t, ms = 1) => t.mock.timers.tick(ms);

function harness(t, overrides = {}) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const calls = [];
  const state = { focused: false };
  const reclaim = createIdleReclaim({
    delayMs: 0,
    isFocused: () => state.focused,
    reclaim: () => {
      calls.push(Date.now());
    },
    ...overrides,
  });
  return { calls, state, reclaim };
}

test('releases once the unfocused window has stayed quiet', async (t) => {
  const { calls, reclaim } = harness(t);
  reclaim.onBlur();
  elapse(t);
  assert.equal(calls.length, 1);
});

test('keeps the heap while the window is focused', async (t) => {
  const { calls, state, reclaim } = harness(t);
  state.focused = true;
  reclaim.onBlur();
  elapse(t);
  assert.equal(calls.length, 0);
});

test('an unreadable window counts as focused', async (t) => {
  const { calls, reclaim } = harness(t, {
    isFocused: () => {
      throw new Error('window is gone');
    },
  });
  reclaim.onBlur();
  elapse(t);
  assert.equal(calls.length, 0);
});

test('a focused window the user walked away from is released by system idle time', async (t) => {
  const idle = { ms: 0 };
  const { calls, state, reclaim } = harness(t, { delayMs: 100, pollMs: 10, systemIdleMs: () => idle.ms });
  // The machine's idle time grows with the clock until the user touches it.
  const away = (ms) => {
    for (let passed = 0; passed < ms; passed += 10) {
      idle.ms += 10;
      elapse(t, 10);
    }
  };
  state.focused = true;
  for (let i = 0; i < 5; i += 1) {
    idle.ms = 0;
    elapse(t, 10);
  }
  assert.equal(calls.length, 0, 'a present user is untouched');
  away(100);
  assert.equal(calls.length, 1);
  away(200);
  assert.equal(calls.length, 1, 'one release per quiet stretch');
  idle.ms = 0;
  away(100);
  assert.equal(calls.length, 2);
  reclaim.dispose();
});

test('a release by the blur timer is not repeated by the idle poll in the same quiet stretch', async (t) => {
  const idle = { ms: 0 };
  const { calls, reclaim } = harness(t, { delayMs: 100, pollMs: 30, systemIdleMs: () => idle.ms });
  const pass = (ms) => {
    for (let passed = 0; passed < ms; passed += 10) {
      idle.ms += 10;
      elapse(t, 10);
    }
  };
  reclaim.onBlur();
  pass(90);
  idle.ms = 0; // the user's last input elsewhere, just before the release
  pass(10);
  assert.equal(calls.length, 1, 'the blur timer released');
  pass(200);
  assert.equal(calls.length, 1);
  reclaim.dispose();
});

test('releases once per quiet stretch', async (t) => {
  const { calls, reclaim } = harness(t);
  reclaim.onBlur();
  elapse(t);
  reclaim.onBlur();
  elapse(t);
  assert.equal(calls.length, 1);
  // Focus refills what was dropped, so the next background stretch earns one.
  reclaim.onFocus();
  reclaim.onBlur();
  elapse(t);
  assert.equal(calls.length, 2);
});

test('a page release put off by a streaming reply is asked for again until it is given or the user is back', async (t) => {
  const idle = { ms: 0 };
  const asked = [];
  let streaming = true;
  const { state, reclaim } = harness(t, {
    delayMs: 100,
    pollMs: 30,
    systemIdleMs: () => idle.ms,
    reclaim: async ({ again }) => {
      asked.push(again);
      return !streaming;
    },
  });
  const poll = async () => {
    elapse(t, 30);
    await Promise.resolve();
    await Promise.resolve();
  };
  reclaim.onBlur();
  for (let i = 0; i < 4; i += 1) await poll();
  assert.deepEqual(asked, [false], 'the quiet window reclaimed; the release was put off');
  await poll();
  assert.deepEqual(asked, [false, true], 'the next poll asks for the release alone');
  streaming = false;
  await poll();
  await poll();
  assert.deepEqual(asked, [false, true, true], 'given once, it is not asked for again');

  streaming = true;
  reclaim.onFocus();
  reclaim.onBlur();
  for (let i = 0; i < 4; i += 1) await poll();
  assert.deepEqual(asked.slice(3), [false]);
  state.focused = true;
  reclaim.onFocus();
  await poll();
  await poll();
  assert.equal(asked.length, 4, 'nothing is released under a user who is back');
  reclaim.dispose();
});

/** `pass` lets time go by in poll-sized steps, with the machine's idle time growing or held by a user at work. */
function present(t, idle) {
  return async (ms, { working = false } = {}) => {
    for (let passed = 0; passed < ms; passed += 10) {
      idle.ms = working ? 5 : idle.ms + 10;
      elapse(t, 10);
      await new Promise(setImmediate);
    }
  };
}

test('a put-off release waits the full idle time after the window was used again and left', async (t) => {
  const idle = { ms: 0 };
  let asked = 0;
  const { state, reclaim } = harness(t, {
    delayMs: 100,
    pollMs: 10,
    systemIdleMs: () => idle.ms,
    reclaim: async () => {
      asked += 1;
      return asked > 1;
    },
  });
  const pass = present(t, idle);
  state.focused = true;
  await pass(100);
  assert.equal(asked, 1, 'the user walked away from the focused window; the release was put off');
  idle.ms = 0;
  elapse(t, 5);
  state.focused = false;
  reclaim.onBlur();
  await pass(90, { working: true });
  assert.equal(asked, 1, 'nothing is freed right after active use');
  await pass(10, { working: true });
  assert.equal(asked, 2);
  reclaim.dispose();
});

test('one reclaim runs at a time, and one that never answers ends when the user is back', async (t) => {
  const idle = { ms: 0 };
  const runs = [];
  const { state, reclaim } = harness(t, {
    delayMs: 100,
    pollMs: 10,
    systemIdleMs: () => idle.ms,
    reclaim: (run) => {
      runs.push(run);
      return new Promise(() => {});
    },
  });
  const pass = present(t, idle);
  reclaim.onBlur();
  await pass(150, { working: true });
  assert.equal(runs.length, 1, 'the unfocused window reclaimed');
  await pass(200);
  assert.equal(runs.length, 1, 'the PC left alone starts no second one beside it');
  assert.equal(runs[0].wanted(), true);

  state.focused = true;
  reclaim.onFocus();
  assert.equal(runs[0].signal.aborted, true);
  idle.ms = 0;
  state.focused = false;
  reclaim.onBlur();
  await pass(100, { working: true });
  assert.equal(runs.length, 2, 'the next quiet stretch gets its own');
  assert.equal(runs[0].wanted(), false);
  assert.equal(runs[1].wanted(), true);
  reclaim.dispose();
  assert.equal(runs[1].wanted(), false);
});

test('input into the focused window ends a reclaim before its next step', async (t) => {
  const idle = { ms: 0 };
  const runs = [];
  const { state, reclaim } = harness(t, {
    delayMs: 100,
    pollMs: 10,
    systemIdleMs: () => idle.ms,
    reclaim: (run) => {
      runs.push(run);
    },
  });
  state.focused = true;
  await present(t, idle)(100);
  assert.equal(runs[0].wanted(), true);
  idle.ms = 0;
  assert.equal(runs[0].wanted(), false);
  reclaim.dispose();
});

test('dispose cancels a pending release', async (t) => {
  const { calls, reclaim } = harness(t, { delayMs: 20 });
  reclaim.onBlur();
  reclaim.dispose();
  elapse(t, 40);
  assert.equal(calls.length, 0);
});

test('closing the window retires its reclaim controller without affecting a replacement', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const calls = [];
  function attach(name) {
    const window = Object.assign(new EventEmitter(), { isDestroyed: () => false, isFocused: () => false });
    const controller = attachWindowIdleReclaim(window, { delayMs: 20, reclaim: () => calls.push(name) });
    window.emit('blur');
    return { window, controller };
  }
  const first = attach('first');
  attach('second');
  first.window.emit('closed');
  elapse(t, 20);
  assert.deepEqual(calls, ['second']);

  first.controller.onBlur();
  elapse(t, 20);
  assert.deepEqual(calls, ['second'], 'a late event cannot rearm the closed window');
});

test('every attached window gets its own reclaim controller, retired with it or at quit', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const calls = [];
  const reclaims = createWindowIdleReclaims((window) => ({ delayMs: 20, reclaim: () => calls.push(window.name) }));
  const open = (name) => {
    const window = Object.assign(new EventEmitter(), { name, isDestroyed: () => false, isFocused: () => false });
    reclaims.attach(window);
    return window;
  };
  const leave = (windows) => {
    for (const window of windows) {
      window.emit('focus');
      window.emit('blur');
    }
    elapse(t, 20);
  };
  const local = open('local');
  const ssh = open('ssh');
  const server = open('server');
  leave([local, ssh, server]);
  assert.deepEqual(calls, ['local', 'ssh', 'server']);

  ssh.emit('closed');
  leave([local, ssh, server]);
  assert.deepEqual(calls.slice(3), ['local', 'server'], 'a closed window no longer reclaims');

  reclaims.dispose();
  leave([local, server]);
  assert.equal(calls.length, 5, 'quit retires the rest');
});

test('purge drops renderer caches', async () => {
  const scripts = [];
  await purgeRendererMemory({
    isDestroyed: () => false,
    executeJavaScript: async (code) => {
      scripts.push(code);
      return true;
    },
  });
  assert.equal(scripts.length, 1);
  assert.ok(scripts[0].includes('mixdog:idle-reclaim'));
});

test('purge never touches the debugger', async () => {
  const trap = () => {
    throw new Error('the reclaim must not use the debugger');
  };
  await purgeRendererMemory({
    isDestroyed: () => false,
    executeJavaScript: async () => true,
    debugger: { isAttached: trap, attach: trap, detach: trap, sendCommand: trap },
  });
});

test('purge survives a document that went away mid-navigation', async () => {
  let attempts = 0;
  await purgeRendererMemory({
    isDestroyed: () => false,
    executeJavaScript: async () => {
      attempts += 1;
      throw new Error('document is gone');
    },
  });
  assert.equal(attempts, 1);
});

test('purge skips a destroyed window', async () => {
  let attempts = 0;
  await purgeRendererMemory({
    isDestroyed: () => true,
    executeJavaScript: async () => {
      attempts += 1;
      throw new Error('unreachable');
    },
  });
  assert.equal(attempts, 0);
});
