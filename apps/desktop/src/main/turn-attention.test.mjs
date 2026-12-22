import assert from 'node:assert/strict';
import test from 'node:test';

import { createTurnAttention } from './turn-attention.ts';

function attention({ focused = false, shown = () => true, allows = () => true, dock = false } = {}) {
  const flashes = [];
  const bounces = [];
  const asked = [];
  const instance = createTurnAttention({
    isFocused: () => focused,
    shows: shown,
    flashFrame: (flag) => flashes.push(flag),
    ...(dock ? { bounceDock: () => bounces.push(true) } : {}),
    allows: (sessionId) => {
      asked.push(sessionId);
      return allows(sessionId);
    },
  });
  const finish = (sessionId = 's1') => instance.onTurnEnd(sessionId);
  return { instance, flashes, bounces, asked, finish };
}

test('a finished turn in an unfocused window flashes; focus clears it', () => {
  const a = attention();
  a.finish();
  assert.deepEqual(a.flashes, [true]);
  assert.deepEqual(a.asked, ['s1']);
  a.instance.onFocus();
  assert.deepEqual(a.flashes, [true, false]);
});

test('with a dock (macOS) a finished turn asks for attention once: the bounce, no flash', () => {
  const a = attention({ dock: true });
  a.finish();
  assert.equal(a.bounces.length, 1);
  a.instance.onFocus();
  assert.deepEqual(a.flashes, []);
});

test('this PC’s preferences can withhold the signal for that session', () => {
  const a = attention({ allows: (sessionId) => sessionId !== 'muted' });
  a.finish('muted');
  assert.deepEqual(a.flashes, []);
  a.instance.onFocus();
  assert.deepEqual(a.flashes, [], 'nothing to clear');
  a.finish('open');
  assert.deepEqual(a.flashes, [true]);
  const mac = attention({ dock: true, allows: (sessionId) => sessionId !== 'muted' });
  mac.finish('muted');
  assert.equal(mac.bounces.length, 0);
});

test('a focused window neither flashes nor asks', () => {
  const a = attention({ focused: true });
  a.finish();
  assert.deepEqual(a.flashes, []);
  assert.deepEqual(a.asked, []);
});

test('a turn that ended in a session the window does not show leaves the taskbar and the dock alone', () => {
  const a = attention({ shown: (sessionId) => sessionId === 'open' });
  a.finish('background');
  assert.deepEqual(a.flashes, []);
  a.finish('open');
  assert.deepEqual(a.flashes, [true]);
  const mac = attention({ dock: true, shown: (sessionId) => sessionId === 'open' });
  mac.finish('background');
  assert.equal(mac.bounces.length, 0);
});
